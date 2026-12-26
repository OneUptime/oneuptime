//! Records put in an episode and taken out of it, as its feed and its Slack, Microsoft Teams,
//! Mattermost and Matrix channels say it, and as each record's own feed does (Node's
//! `IncidentEpisodeMemberService` and `AlertEpisodeMemberService`).

use crate::entry_words::{episode_of_member, member_removed, members_added, mention, Mention};
use crate::feed::{find_by_id, GREEN_500, YELLOW_500};
use crate::record_entries::{RecordEntry, RecordFeeds};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};

/// The records a kind of episode holds.
struct Members {
    record_type: WorkspaceEventType,
    table: &'static str,
    label: &'static str,
    number: &'static str,
    /// The episode's entries of a record added to it, and of one removed.
    added: &'static str,
    removed: &'static str,
    /// The record's own entries of it.
    joined: &'static str,
    left: &'static str,
}

const INCIDENTS: Members = Members {
    record_type: WorkspaceEventType::Incident,
    table: "Incident",
    label: "Incident",
    number: "incidentNumber",
    added: "IncidentAdded",
    removed: "IncidentRemoved",
    joined: "IncidentUpdated",
    left: "IncidentUpdated",
};

const ALERTS: Members = Members {
    record_type: WorkspaceEventType::Alert,
    table: "Alert",
    label: "Alert",
    number: "alertNumber",
    added: "AlertAdded",
    removed: "AlertRemoved",
    joined: "AddedToEpisode",
    left: "RemovedFromEpisode",
};

/// The records `episode` holds; none for a record that is no episode.
const fn members_of(episode: WorkspaceEventType) -> Option<&'static Members> {
    match episode {
        WorkspaceEventType::IncidentEpisode => Some(&INCIDENTS),
        WorkspaceEventType::AlertEpisode => Some(&ALERTS),
        _ => None,
    }
}

async fn read(service: &PgService, table: &str, number: &str, id: &str) -> Result<PgRow, DbError> {
    let prefixed = format!("{number}WithPrefix");
    let columns = [number, &prefixed, "title", "isPrivate"];
    Ok(find_by_id(service, table, id, &columns)
        .await?
        .unwrap_or_default())
}

impl Members {
    async fn mention(&self, service: &PgService, id: &str) -> Result<Mention, DbError> {
        let row = read(service, self.table, self.number, id).await?;
        Ok(mention(self.label, self.number, &row))
    }

    /// Those of `ids` that are records of this kind, as an entry names them, in their order:
    /// one that is gone, or never was, is named by none (`createIncidentsAddedFeedItem`).
    async fn mentions_of_those_there(
        &self,
        service: &PgService,
        ids: &[String],
    ) -> Result<(Vec<String>, Vec<Mention>), DbError> {
        let (mut there, mut mentions) = (Vec::new(), Vec::new());
        for id in ids.iter().filter(|id| uuid::Uuid::parse_str(id).is_ok()) {
            let prefixed = format!("{}WithPrefix", self.number);
            let columns = [self.number, &prefixed, "title", "isPrivate"];
            if let Some(row) = find_by_id(service, self.table, id, &columns).await? {
                mentions.push(mention(self.label, self.number, &row));
                there.push(id.clone());
            }
        }
        Ok((there, mentions))
    }
}

async fn episode_mention(
    service: &PgService,
    episode: &WorkspaceRecord,
) -> Result<Mention, DbError> {
    let table = episode.event_type.table().unwrap_or_default();
    let row = read(service, table, "episodeNumber", &episode.id).await?;
    Ok(mention("Episode", "episodeNumber", &row))
}

impl RecordFeeds {
    /// Writes in an episode's feed that records were added to it at once, posts it in its
    /// channels, whose topic follows a title that counts them, and writes in each record's own
    /// feed which episode it is in. A failure is logged: false when the episode's feed does not
    /// say it.
    pub async fn tell_members_added(
        &self,
        service: &PgService,
        episode: &WorkspaceRecord,
        member_ids: &[String],
        added_by: Option<&str>,
        props: &InteractionProps,
    ) -> bool {
        let Some(members) = members_of(episode.event_type) else {
            return true;
        };
        let told = async {
            let (member_ids, mentions) =
                members.mentions_of_those_there(service, member_ids).await?;
            let Some(said) = members_added(&mentions, &members.label.to_lowercase()) else {
                return Ok::<_, DbError>(());
            };
            let entry = RecordEntry::new(members.added, said)
                .color(YELLOW_500)
                .made_by(added_by, props)
                .posted_with_author();
            self.write_checked(service, episode, entry).await?;
            let of_member = episode_of_member(false, &episode_mention(service, episode).await?);
            for id in &member_ids {
                let member = WorkspaceRecord::new(
                    episode.project_id.as_str(),
                    members.record_type,
                    id.as_str(),
                );
                let entry = RecordEntry::new(members.joined, of_member.clone())
                    .color(YELLOW_500)
                    .made_by(added_by, props);
                self.write(service, &member, entry).await;
            }
            Ok(())
        };
        let told = told.await;
        self.workspace_messaging
            .refresh_channel_topic(episode)
            .await;
        let is_told = told.is_ok();
        log_failure(episode, told);
        is_told
    }

    /// Whether an episode's feed says that these records were added to it at once
    /// ([`Self::tell_members_added`]).
    pub async fn has_told_members_added(
        &self,
        service: &PgService,
        episode: &WorkspaceRecord,
        member_ids: &[String],
    ) -> Result<bool, DbError> {
        let Some(members) = members_of(episode.event_type) else {
            return Ok(false);
        };
        let (_, mentions) = members.mentions_of_those_there(service, member_ids).await?;
        let Some(told) = members_added(&mentions, &members.label.to_lowercase()) else {
            return Ok(false);
        };
        self.has_entry(service, episode, members.added, |said| said == told)
            .await
    }

    /// Writes in an episode's feed that a record was taken out of it, posts it in its channels,
    /// whose topic follows a title that counts them, and writes it in the record's own feed.
    pub async fn tell_member_removed(
        &self,
        service: &PgService,
        episode: &WorkspaceRecord,
        member_id: &str,
        props: &InteractionProps,
    ) {
        let Some(members) = members_of(episode.event_type) else {
            return;
        };
        let told = async {
            let said = member_removed(&members.mention(service, member_id).await?);
            let entry = RecordEntry::new(members.removed, said)
                .color(GREEN_500)
                .posted();
            self.write(service, episode, entry).await;
            let member =
                WorkspaceRecord::new(episode.project_id.as_str(), members.record_type, member_id);
            let said = episode_of_member(true, &episode_mention(service, episode).await?);
            let entry = RecordEntry::new(members.left, said)
                .color(GREEN_500)
                .made_by(None, props);
            self.write(service, &member, entry).await;
            Ok::<_, DbError>(())
        };
        log_failure(episode, told.await);
        self.workspace_messaging
            .refresh_channel_topic(episode)
            .await;
    }
}

fn log_failure(episode: &WorkspaceRecord, told: Result<(), DbError>) {
    if let Err(error) = told {
        tracing::error!(
            episode_id = %episode.id,
            error = %error,
            "that an episode's records changed could not be written in its feed"
        );
    }
}
