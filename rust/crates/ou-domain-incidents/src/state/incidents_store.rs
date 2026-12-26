//! Wave 3 storage trait (`IncidentsStore`) and in-memory reference implementation.

use super::*;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt;

// ============================================================================
// Wave 3 Storage Trait & In-Memory Reference Implementation
// ============================================================================

/// Storage trait backing all Wave 3 domain engines and HTTP routes.
#[async_trait]
pub trait IncidentsStore: Send + Sync + fmt::Debug {
    /// Returns the underlying PostgreSQL pool when this store is backed by Postgres,
    /// or `None` for the in-memory reference store.
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    /// Loads a project by UUID.
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError>;
    /// Upserts a project record.
    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError>;
    /// Atomically allocates the next counter value for `(project_id, kind)`:
    /// `GREATEST(counter + 1, COALESCE(startsAt, 0))` and returns `(counter, prefix)`.
    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError>;

    /// Lists ordered state definitions for `(project_id, record_kind)`.
    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError>;
    /// Upserts a state definition.
    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        state: StateDefinition,
    ) -> Result<(), DomainError>;

    /// Lists live (non-deleted) timeline rows for `(record_kind, record_id)`.
    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError>;
    /// Inserts or updates a timeline row.
    async fn save_timeline_row(&self, row: StateTimelineRow) -> Result<(), DomainError>;
    /// Updates the current state ID on the parent record.
    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError>;

    /// Loads an incident by UUID.
    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError>;
    /// Lists all incidents in a project.
    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError>;
    /// Upserts an incident.
    async fn upsert_incident(&self, incident: IncidentRecord) -> Result<(), DomainError>;

    /// Loads an alert by UUID.
    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError>;
    /// Lists all alerts in a project.
    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError>;
    /// Upserts an alert.
    async fn upsert_alert(&self, alert: AlertRecord) -> Result<(), DomainError>;

    /// Loads an episode by kind and UUID.
    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError>;
    /// Lists episodes of `kind` in `project_id`.
    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError>;
    /// Upserts an episode.
    async fn upsert_episode(&self, episode: EpisodeRecord) -> Result<(), DomainError>;

    /// Lists all episode memberships for a record (across episodes of the same kind).
    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError>;
    /// Lists all members of a given episode.
    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError>;
    /// Inserts an episode membership row.
    async fn add_episode_member(&self, member: EpisodeMemberRecord) -> Result<(), DomainError>;

    /// Loads a stored file blob by UUID.
    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError>;
    /// Stores a file blob.
    async fn upsert_file(&self, file: FileRecord) -> Result<(), DomainError>;

    /// Loads a note by kind and UUID.
    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError>;
    /// Upserts a note.
    async fn upsert_note(&self, note: NoteRecord) -> Result<(), DomainError>;

    /// Loads public note approval policy for `(project_id, note_kind)`.
    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError>;
    /// Upserts public note approval policy.
    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError>;

    /// Loads public note approval request for `(note_kind, note_id)`.
    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError>;
    /// Upserts a public note approval request.
    async fn upsert_approval_request(
        &self,
        req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError>;

    /// Appends one or more feed items (server writes skip membership validation).
    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError>;
    /// Lists feed items for `(record_kind, record_id)`.
    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError>;

    /// Lists action items for an incident.
    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError>;
    /// Gets an action item by UUID.
    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError>;
    /// Upserts an action item.
    async fn upsert_action_item(&self, item: PostmortemActionItemRecord)
        -> Result<(), DomainError>;

    /// Gets a video call by UUID.
    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError>;
    /// Upserts a video call.
    async fn upsert_video_call(&self, call: IncidentVideoCallRecord) -> Result<(), DomainError>;
    /// Keeps what was decided about the root cause that OneUptime AI suggests from a call, and by
    /// whom and when, unless it is undone. `false` when the call suggests none any more.
    async fn review_suggested_root_cause(
        &self,
        call_id: &str,
        decision: RootCauseSuggestionStatus,
        reviewed: Option<(DateTime<Utc>, Option<String>)>,
    ) -> Result<bool, DomainError>;

    /// Lists affected resources in a project.
    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError>;
    /// Upserts an affected resource catalog entry.
    async fn upsert_affected_resource(
        &self,
        entry: AffectedResourceEntry,
    ) -> Result<(), DomainError>;

    /// Gets a monitor by UUID.
    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError>;
    /// Lists all monitors in a project.
    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError>;
    /// Upserts a monitor summary.
    async fn upsert_monitor(&self, monitor: MonitorSummary) -> Result<(), DomainError>;
    /// Lists `(id, name)` pairs for the project's incident severities and alert severities
    /// (ordered by `order`, used by monitor-driven Fire Drill `#13876`).
    async fn list_project_severities(
        &self,
        _project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        Ok((Vec::new(), Vec::new()))
    }

    /// Looks up a single project severity of `record_kind` (`"Incident"` or `"Alert"`),
    /// returning its display name when found in `project_id`.
    async fn find_project_severity(
        &self,
        project_id: &str,
        record_kind: &str,
        severity_id: &str,
    ) -> Result<Option<String>, DomainError> {
        let (inc_sevs, alert_sevs) = self.list_project_severities(project_id).await?;
        let list = if record_kind.eq_ignore_ascii_case("Alert") {
            alert_sevs
        } else {
            inc_sevs
        };
        Ok(list
            .into_iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(severity_id))
            .map(|(_, name)| name))
    }

    /// Lists status pages in a project.
    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError>;
    /// Upserts a status page summary.
    async fn upsert_status_page(&self, page: StatusPageSummary) -> Result<(), DomainError>;

    /// Lists notification audit entries for `(record_kind, record_id)`.
    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError>;
    /// Appends a notification audit entry.
    async fn add_who_was_told(&self, entry: WhoWasToldEntry) -> Result<(), DomainError>;

    /// Lists AI activity logs for a project.
    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError>;
    /// Appends an AI activity log entry.
    async fn add_ai_activity_log(&self, entry: AiActivityLogEntry) -> Result<(), DomainError>;
    /// Supplementary AI insights/outcomes rows (not-started reasons, PR fixes) for a project
    /// (#14083). Which held pages and open findings there are is asked as the reader instead.
    async fn list_ai_activity_extras(
        &self,
        _project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        Ok(AiActivityStoreExtras::default())
    }
}

/// Thread-safe in-memory test implementation of `IncidentsStore` (production servers use
/// PostgreSQL stores).
#[derive(Debug, Default)]
pub struct InMemoryIncidentsStore {
    projects: RwLock<HashMap<String, ProjectRecord>>,
    states: RwLock<HashMap<(String, StateTimelineRecordKind), Vec<StateDefinition>>>,
    timelines: RwLock<HashMap<(StateTimelineRecordKind, String), Vec<StateTimelineRow>>>,
    incidents: RwLock<HashMap<String, IncidentRecord>>,
    alerts: RwLock<HashMap<String, AlertRecord>>,
    episodes: RwLock<HashMap<(EpisodeKind, String), EpisodeRecord>>,
    episode_members: RwLock<Vec<EpisodeMemberRecord>>,
    files: RwLock<HashMap<String, FileRecord>>,
    notes: RwLock<HashMap<(NoteKind, String), NoteRecord>>,
    approval_policies: RwLock<HashMap<(String, NoteKind), PublicNoteApprovalPolicy>>,
    approval_requests: RwLock<HashMap<(NoteKind, String), PublicNoteApprovalRequestRecord>>,
    feeds: RwLock<Vec<FeedItemRecord>>,
    action_items: RwLock<HashMap<String, PostmortemActionItemRecord>>,
    video_calls: RwLock<HashMap<String, IncidentVideoCallRecord>>,
    affected_resources: RwLock<Vec<AffectedResourceEntry>>,
    monitors: RwLock<HashMap<String, MonitorSummary>>,
    incident_severities: RwLock<HashMap<String, Vec<(String, String)>>>,
    alert_severities: RwLock<HashMap<String, Vec<(String, String)>>>,
    status_pages: RwLock<HashMap<String, StatusPageSummary>>,
    who_was_told: RwLock<Vec<WhoWasToldEntry>>,
    ai_logs: RwLock<Vec<AiActivityLogEntry>>,
    ai_extras: RwLock<HashMap<String, AiActivityStoreExtras>>,
}

impl InMemoryIncidentsStore {
    /// Stores supplementary AI activity rows for a project (used in tests).
    pub fn set_ai_activity_extras(&self, project_id: &str, extras: AiActivityStoreExtras) {
        self.ai_extras
            .write()
            .insert(project_id.to_lowercase(), extras);
    }

    /// Seeds an incident or alert severity in `project_id` (used in tests).
    pub fn seed_project_severity(
        &self,
        project_id: &str,
        record_kind: &str,
        severity_id: &str,
        name: &str,
    ) {
        let map = if record_kind.eq_ignore_ascii_case("Alert") {
            &self.alert_severities
        } else {
            &self.incident_severities
        };
        let mut guard = map.write();
        let entries = guard.entry(project_id.to_lowercase()).or_default();
        if let Some(existing) = entries
            .iter_mut()
            .find(|(id, _)| id.eq_ignore_ascii_case(severity_id))
        {
            existing.1 = name.to_string();
        } else {
            entries.push((severity_id.to_lowercase(), name.to_string()));
        }
    }
}

impl InMemoryIncidentsStore {
    /// Creates an empty in-memory incidents store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl IncidentsStore for InMemoryIncidentsStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        Ok(self
            .projects
            .read()
            .get(&project_id.to_lowercase())
            .cloned())
    }

    async fn upsert_project(&self, mut project: ProjectRecord) -> Result<(), DomainError> {
        project.id = project.id.to_lowercase();
        self.projects.write().insert(project.id.clone(), project);
        Ok(())
    }

    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError> {
        let mut projects = self.projects.write();
        let proj = projects
            .get_mut(&project_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
        let seq = proj
            .sequences
            .entry(kind)
            .or_insert_with(|| NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: None,
            });
        // Exact Postgres SQL semantics: GREATEST(counter + 1, COALESCE(startsAt, 0))
        let next = (seq.counter + 1).max(seq.starts_at.unwrap_or(0));
        seq.counter = next;
        Ok((next, seq.prefix.clone()))
    }

    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError> {
        let mut list = self
            .states
            .read()
            .get(&(project_id.to_lowercase(), record_kind))
            .cloned()
            .unwrap_or_default();
        list.sort_by_key(|s| (s.order.unwrap_or(i32::MAX), s.id.clone()));
        Ok(list)
    }

    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        mut state: StateDefinition,
    ) -> Result<(), DomainError> {
        state.id = state.id.to_lowercase();
        state.project_id = state.project_id.to_lowercase();
        let mut guard = self.states.write();
        let list = guard
            .entry((state.project_id.clone(), record_kind))
            .or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.id == state.id) {
            *existing = state;
        } else {
            list.push(state);
        }
        Ok(())
    }

    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError> {
        let mut rows: Vec<StateTimelineRow> = self
            .timelines
            .read()
            .get(&(record_kind, record_id.to_lowercase()))
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.deleted_at.is_none())
            .collect();
        rows.sort_by(|a, b| {
            a.starts_at
                .cmp(&b.starts_at)
                .then_with(|| match (a.ends_at, b.ends_at) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (Some(x), Some(y)) => x.cmp(&y),
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(rows)
    }

    async fn save_timeline_row(&self, mut row: StateTimelineRow) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.record_id = row.record_id.to_lowercase();
        row.project_id = row.project_id.to_lowercase();
        row.state_id = row.state_id.to_lowercase();
        let mut guard = self.timelines.write();
        let rows = guard
            .entry((row.record_kind, row.record_id.clone()))
            .or_default();
        if let Some(existing) = rows.iter_mut().find(|r| r.id == row.id) {
            *existing = row;
        } else {
            rows.push(row);
        }
        Ok(())
    }

    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let rid = record_id.to_lowercase();
        let sid = state_id.to_lowercase();
        match record_kind {
            StateTimelineRecordKind::Incident => {
                if let Some(inc) = self.incidents.write().get_mut(&rid) {
                    inc.current_incident_state_id = sid;
                }
            }
            StateTimelineRecordKind::Alert => {
                if let Some(alert) = self.alerts.write().get_mut(&rid) {
                    alert.current_alert_state_id = sid;
                }
            }
            StateTimelineRecordKind::IncidentEpisode => {
                if let Some(ep) = self.episodes.write().get_mut(&(EpisodeKind::Incident, rid)) {
                    ep.current_state_id = sid;
                    ep.resolved_at = resolved_at;
                }
            }
            StateTimelineRecordKind::AlertEpisode => {
                if let Some(ep) = self.episodes.write().get_mut(&(EpisodeKind::Alert, rid)) {
                    ep.current_state_id = sid;
                    ep.resolved_at = resolved_at;
                }
            }
            StateTimelineRecordKind::ScheduledMaintenance => {}
        }
        Ok(())
    }

    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError> {
        Ok(self
            .incidents
            .read()
            .get(&incident_id.to_lowercase())
            .cloned())
    }

    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<IncidentRecord> = self
            .incidents
            .read()
            .values()
            .filter(|i| i.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_incident(&self, mut incident: IncidentRecord) -> Result<(), DomainError> {
        incident.id = incident.id.to_lowercase();
        incident.project_id = incident.project_id.to_lowercase();
        incident.current_incident_state_id = incident.current_incident_state_id.to_lowercase();
        self.incidents.write().insert(incident.id.clone(), incident);
        Ok(())
    }

    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError> {
        Ok(self.alerts.read().get(&alert_id.to_lowercase()).cloned())
    }

    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<AlertRecord> = self
            .alerts
            .read()
            .values()
            .filter(|a| a.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_alert(&self, mut alert: AlertRecord) -> Result<(), DomainError> {
        alert.id = alert.id.to_lowercase();
        alert.project_id = alert.project_id.to_lowercase();
        alert.current_alert_state_id = alert.current_alert_state_id.to_lowercase();
        self.alerts.write().insert(alert.id.clone(), alert);
        Ok(())
    }

    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError> {
        Ok(self
            .episodes
            .read()
            .get(&(kind, episode_id.to_lowercase()))
            .cloned())
    }

    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<EpisodeRecord> = self
            .episodes
            .read()
            .iter()
            .filter(|((k, _), ep)| *k == kind && ep.project_id == pid)
            .map(|(_, ep)| ep.clone())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_episode(&self, mut episode: EpisodeRecord) -> Result<(), DomainError> {
        episode.id = episode.id.to_lowercase();
        episode.project_id = episode.project_id.to_lowercase();
        episode.current_state_id = episode.current_state_id.to_lowercase();
        self.episodes
            .write()
            .insert((episode.kind, episode.id.clone()), episode);
        Ok(())
    }

    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let rid = record_id.to_lowercase();
        Ok(self
            .episode_members
            .read()
            .iter()
            .filter(|m| m.project_id == pid && m.kind == kind && m.record_id == rid)
            .cloned()
            .collect())
    }

    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let eid = episode_id.to_lowercase();
        Ok(self
            .episode_members
            .read()
            .iter()
            .filter(|m| m.kind == kind && m.episode_id == eid)
            .cloned()
            .collect())
    }

    async fn add_episode_member(&self, mut member: EpisodeMemberRecord) -> Result<(), DomainError> {
        member.id = member.id.to_lowercase();
        member.project_id = member.project_id.to_lowercase();
        member.episode_id = member.episode_id.to_lowercase();
        member.record_id = member.record_id.to_lowercase();
        let mut guard = self.episode_members.write();
        if !guard.iter().any(|m| {
            m.kind == member.kind
                && m.episode_id == member.episode_id
                && m.record_id == member.record_id
        }) {
            guard.push(member);
        }
        Ok(())
    }

    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError> {
        Ok(self.files.read().get(&file_id.to_lowercase()).cloned())
    }

    async fn upsert_file(&self, mut file: FileRecord) -> Result<(), DomainError> {
        file.id = file.id.to_lowercase();
        file.project_id = file.project_id.to_lowercase();
        self.files.write().insert(file.id.clone(), file);
        Ok(())
    }

    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError> {
        Ok(self
            .notes
            .read()
            .get(&(kind, note_id.to_lowercase()))
            .cloned())
    }

    async fn upsert_note(&self, mut note: NoteRecord) -> Result<(), DomainError> {
        note.id = note.id.to_lowercase();
        note.project_id = note.project_id.to_lowercase();
        note.parent_id = note.parent_id.to_lowercase();
        self.notes
            .write()
            .insert((note.kind, note.id.clone()), note);
        Ok(())
    }

    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError> {
        Ok(self
            .approval_policies
            .read()
            .get(&(project_id.to_lowercase(), note_kind))
            .cloned())
    }

    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        mut policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError> {
        policy.project_id = policy.project_id.to_lowercase();
        self.approval_policies
            .write()
            .insert((policy.project_id.clone(), note_kind), policy);
        Ok(())
    }

    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError> {
        Ok(self
            .approval_requests
            .read()
            .get(&(note_kind, note_id.to_lowercase()))
            .cloned())
    }

    async fn upsert_approval_request(
        &self,
        mut req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError> {
        req.id = req.id.to_lowercase();
        req.project_id = req.project_id.to_lowercase();
        req.note_id = req.note_id.to_lowercase();
        self.approval_requests
            .write()
            .insert((req.note_kind, req.note_id.clone()), req);
        Ok(())
    }

    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError> {
        let mut guard = self.feeds.write();
        for mut item in items {
            item.project_id = item.project_id.to_lowercase();
            item.record_id = item.record_id.to_lowercase();
            guard.push(item);
        }
        Ok(())
    }

    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError> {
        let rid = record_id.to_lowercase();
        Ok(self
            .feeds
            .read()
            .iter()
            .filter(|f| f.record_kind == record_kind && f.record_id == rid)
            .cloned()
            .collect())
    }

    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError> {
        let iid = incident_id.to_lowercase();
        let mut items: Vec<PostmortemActionItemRecord> = self
            .action_items
            .read()
            .values()
            .filter(|i| i.incident_id == iid)
            .cloned()
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(items)
    }

    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError> {
        Ok(self
            .action_items
            .read()
            .get(&action_item_id.to_lowercase())
            .cloned())
    }

    async fn upsert_action_item(
        &self,
        mut item: PostmortemActionItemRecord,
    ) -> Result<(), DomainError> {
        item.id = item.id.to_lowercase();
        item.project_id = item.project_id.to_lowercase();
        item.incident_id = item.incident_id.to_lowercase();
        self.action_items.write().insert(item.id.clone(), item);
        Ok(())
    }

    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError> {
        Ok(self
            .video_calls
            .read()
            .get(&call_id.to_lowercase())
            .cloned())
    }

    async fn upsert_video_call(
        &self,
        mut call: IncidentVideoCallRecord,
    ) -> Result<(), DomainError> {
        call.id = call.id.to_lowercase();
        call.project_id = call.project_id.to_lowercase();
        call.incident_id = call.incident_id.to_lowercase();
        self.video_calls.write().insert(call.id.clone(), call);
        Ok(())
    }

    async fn review_suggested_root_cause(
        &self,
        call_id: &str,
        decision: RootCauseSuggestionStatus,
        reviewed: Option<(DateTime<Utc>, Option<String>)>,
    ) -> Result<bool, DomainError> {
        let mut calls = self.video_calls.write();
        let Some(call) = calls
            .get_mut(&call_id.to_lowercase())
            .filter(|call| call.root_cause_suggestion_status.is_some())
        else {
            return Ok(false);
        };
        let (at, by) = reviewed.unzip();
        call.root_cause_suggestion_status = Some(decision);
        call.root_cause_suggestion_reviewed_at = at;
        call.root_cause_suggestion_reviewed_by_user_id = by.flatten();
        Ok(true)
    }

    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .affected_resources
            .read()
            .iter()
            .filter(|r| r.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_affected_resource(
        &self,
        mut entry: AffectedResourceEntry,
    ) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        let mut guard = self.affected_resources.write();
        if let Some(existing) = guard
            .iter_mut()
            .find(|r| r.id == entry.id && r.kind == entry.kind)
        {
            *existing = entry;
        } else {
            guard.push(entry);
        }
        Ok(())
    }

    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError> {
        Ok(self
            .monitors
            .read()
            .get(&monitor_id.to_lowercase())
            .cloned())
    }

    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .monitors
            .read()
            .values()
            .filter(|m| m.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_monitor(&self, mut monitor: MonitorSummary) -> Result<(), DomainError> {
        monitor.id = monitor.id.to_lowercase();
        monitor.project_id = monitor.project_id.to_lowercase();
        self.monitors.write().insert(monitor.id.clone(), monitor);
        Ok(())
    }

    async fn list_project_severities(
        &self,
        project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        let pid = project_id.to_lowercase();
        let inc = self
            .incident_severities
            .read()
            .get(&pid)
            .cloned()
            .unwrap_or_default();
        let alert = self
            .alert_severities
            .read()
            .get(&pid)
            .cloned()
            .unwrap_or_default();
        Ok((inc, alert))
    }

    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .status_pages
            .read()
            .values()
            .filter(|s| s.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_status_page(&self, mut page: StatusPageSummary) -> Result<(), DomainError> {
        page.id = page.id.to_lowercase();
        page.project_id = page.project_id.to_lowercase();
        self.status_pages.write().insert(page.id.clone(), page);
        Ok(())
    }

    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        let rid = record_id.to_lowercase();
        Ok(self
            .who_was_told
            .read()
            .iter()
            .filter(|e| e.project_id == pid && e.record_kind == record_kind && e.record_id == rid)
            .cloned()
            .collect())
    }

    async fn add_who_was_told(&self, mut entry: WhoWasToldEntry) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        entry.record_id = entry.record_id.to_lowercase();
        self.who_was_told.write().push(entry);
        Ok(())
    }

    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut logs: Vec<AiActivityLogEntry> = self
            .ai_logs
            .read()
            .iter()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect();
        logs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        Ok(logs)
    }

    async fn add_ai_activity_log(&self, mut entry: AiActivityLogEntry) -> Result<(), DomainError> {
        entry.id = entry.id.to_lowercase();
        entry.project_id = entry.project_id.to_lowercase();
        entry.subject_id = entry.subject_id.to_lowercase();
        self.ai_logs.write().push(entry);
        Ok(())
    }

    async fn list_ai_activity_extras(
        &self,
        project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        Ok(self
            .ai_extras
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }
}
