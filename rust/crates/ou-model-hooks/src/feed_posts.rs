//! A feed entry posted to its record's Slack, Microsoft Teams, Mattermost and Matrix channels
//! (Node's `FeedWorkspaceNotification` and `FeedUpdateKinds`): which update it is, for the rules
//! that choose the updates they post, and who it opens with - the entry's own author, as the
//! Dashboard's feed shows it, or nobody.

use crate::incident_feed::{FeedApiKeyActor, UNNAMED_API_KEY_NAME};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, WorkspaceUpdateKind,
};

/// The update an entry of a record's feed is by its type (`FeedUpdateKinds`). Its writer says it
/// where the type alone does not: a state change that resolves the record, an edit of its
/// severity. A type no rule has a box for is [`WorkspaceUpdateKind::Other`]: Everything else.
pub fn update_kind_of(record: WorkspaceEventType, entry_type: &str) -> WorkspaceUpdateKind {
    use WorkspaceEventType as Record;
    use WorkspaceUpdateKind as Kind;
    let is_episode = matches!(record, Record::IncidentEpisode | Record::AlertEpisode);
    match entry_type {
        "IncidentCreated"
        | "AlertCreated"
        | "EpisodeCreated"
        | "ScheduledMaintenanceCreated"
        | "OnCallDutyPolicyCreated" => Kind::Created,
        "IncidentStateChanged"
        | "AlertStateChanged"
        | "EpisodeStateChanged"
        | "ScheduledMaintenanceStateChanged" => Kind::StateChanges,
        "IncidentUpdated" | "AlertUpdated" => Kind::Edits,
        "RemediationNotes" if matches!(record, Record::Incident | Record::Alert) => Kind::Edits,
        // An alert has no status page: nothing of it is a public note.
        "PublicNote" | "PublicNoteApproval" if record != Record::Alert => Kind::PublicNotes,
        "PrivateNote" => Kind::PrivateNotes,
        "OwnerUserAdded"
        | "OwnerTeamAdded"
        | "OwnerUserRemoved"
        | "OwnerTeamRemoved"
        | "IncidentMemberAdded"
        | "IncidentMemberRemoved" => Kind::Owners,
        "OnCallPolicy" | "OnCallNotification" | "OnCallRuleExecuted"
            if record != Record::ScheduledMaintenance =>
        {
            Kind::Paging
        }
        "IncidentAdded" | "IncidentRemoved" | "AlertAdded" | "AlertRemoved" if is_episode => {
            Kind::EpisodeMembers
        }
        "PostmortemNote" if record == Record::Incident => Kind::Postmortem,
        "RootCause" | "AutoRemediation" | "VideoCallSummary"
            if matches!(record, Record::Incident | Record::Alert) =>
        {
            Kind::Ai
        }
        "VideoCallStarted" => Kind::VideoCallStarted,
        // Who is on call now; who is next where the hand-off says so.
        "RosterHandoff" => Kind::OnCallNow,
        "CoverageGapStarted" => Kind::NobodyOnCall,
        "UserOverrideAdded" | "UserOverrideChanged" | "UserOverrideRemoved" => Kind::Overrides,
        "OnCallDutyScheduleAdded"
        | "OnCallRuleChanged"
        | "OnCallDutyScheduleRemoved"
        | "UserAdded"
        | "UserRemoved"
        | "TeamAdded"
        | "TeamRemoved" => Kind::PolicyChanges,
        _ => Kind::Other,
    }
}

/// Who made the change an entry is about: a person, or the project API key that did when no person
/// did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryAuthor {
    /// The person's OneUptime user id.
    pub user_id: Option<String>,
    /// The API key's name.
    pub api_key_name: Option<String>,
}

impl EntryAuthor {
    /// The person, else the key; nobody for a change OneUptime made itself.
    pub fn of(user_id: Option<&str>, api_key: &FeedApiKeyActor) -> Self {
        if let Some(user_id) = user_id.filter(|user_id| !user_id.is_empty()) {
            return Self {
                user_id: Some(user_id.to_string()),
                api_key_name: None,
            };
        }
        Self {
            user_id: None,
            api_key_name: api_key.api_key_id.as_ref().map(|_| {
                api_key
                    .api_key_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(UNNAMED_API_KEY_NAME)
                    .to_string()
            }),
        }
    }
}

/// An entry of a record's feed as the message posted to its channels: opening with `author`, whom
/// the entry is written to follow ("Added **Ana** as the owner"), and sent where the rules want
/// the update it is. A monitor's entry goes wherever its messages go.
pub fn entry_message(
    record: WorkspaceRecord,
    entry_type: &str,
    markdown: impl Into<String>,
    author: EntryAuthor,
) -> WorkspaceMessage {
    let kind = (record.event_type != WorkspaceEventType::Monitor)
        .then(|| update_kind_of(record.event_type, entry_type));
    let mut message = WorkspaceMessage::new(record, markdown);
    message.update_kinds = kind.map(|kind| vec![kind]);
    message.author_user_id = author.user_id;
    message.author_api_key_name = author.api_key_name;
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceEventType as Record;
    use WorkspaceUpdateKind as Kind;

    #[test]
    fn an_entry_is_the_update_its_type_says() {
        for (record, entry_type, kind) in [
            (Record::Incident, "IncidentCreated", Kind::Created),
            (Record::Incident, "RootCause", Kind::Ai),
            (Record::IncidentEpisode, "RootCause", Kind::Other),
            (Record::Incident, "PostmortemNote", Kind::Postmortem),
            (Record::IncidentEpisode, "PostmortemNote", Kind::Other),
            (Record::Alert, "PublicNote", Kind::Other),
            (
                Record::ScheduledMaintenance,
                "PublicNote",
                Kind::PublicNotes,
            ),
            (Record::ScheduledMaintenance, "OnCallPolicy", Kind::Other),
            (Record::AlertEpisode, "OnCallPolicy", Kind::Paging),
            (Record::AlertEpisode, "AlertAdded", Kind::EpisodeMembers),
            (Record::Incident, "AlertLinked", Kind::Other),
            (Record::Alert, "RemediationNotes", Kind::Edits),
            (
                Record::ScheduledMaintenance,
                "RemediationNotes",
                Kind::Other,
            ),
            (Record::OnCallDutyPolicy, "UserAdded", Kind::PolicyChanges),
        ] {
            assert_eq!(update_kind_of(record, entry_type), kind, "{entry_type}");
        }
    }

    #[test]
    fn a_message_opens_with_who_made_the_change() {
        let key = FeedApiKeyActor::new("k", Some(" "));
        let message = |author| {
            entry_message(
                WorkspaceRecord::new("p", Record::Incident, "i"),
                "OwnerUserAdded",
                "Added Ana.",
                author,
            )
        };
        let by_ana = message(EntryAuthor::of(Some("ana"), &key));
        assert_eq!(by_ana.author_user_id.as_deref(), Some("ana"));
        assert_eq!(by_ana.author_api_key_name, None);
        assert_eq!(by_ana.update_kinds, Some(vec![Kind::Owners]));
        let by_key = message(EntryAuthor::of(Some(""), &key));
        assert_eq!(
            by_key.author_api_key_name.as_deref(),
            Some(UNNAMED_API_KEY_NAME)
        );
        assert_eq!(
            EntryAuthor::of(None, &FeedApiKeyActor::default()),
            EntryAuthor::default()
        );
    }

    #[test]
    fn a_monitor_s_rules_post_every_update() {
        let message = entry_message(
            WorkspaceRecord::new("p", Record::Monitor, "m"),
            "MonitorStatusChanged",
            "Down",
            EntryAuthor::default(),
        );
        assert_eq!(message.update_kinds, None);
    }
}
