//! The name of a channel a rule opens for a record (Node's `WorkspaceChannelName`,
//! `Common/Utils/Workspace/WorkspaceChannelName.ts`).
//!
//! - With no prefix on the rule, the channel is the record's own name: `inc-42` for incident
//!   INC-42, `sm-7` for maintenance event SM-7, `apihealth` for the monitor "API Health".
//! - With a prefix, the prefix comes first: `prod-` makes `prod-inc-42`.
//!
//! What the workspace does not take is left out. A name longer than it takes is shortened, the
//! prefix first, so the record's part, which tells one channel from the next, stays whole. A name
//! somebody has already is tried again with `-2` to `-5` after it ([`MAX_NAME_ATTEMPTS`]). The
//! rule form previews the same name (`Common/Utils`), so the two must stay alike.

use ou_db_pg::workspace_messaging::{
    WorkspaceChannelNameSource, WorkspaceEventType, WorkspaceType,
};

/// How many names are tried for one channel: the name, then `-2` to `-5` after it.
pub(crate) const MAX_NAME_ATTEMPTS: usize = 5;

/// What a channel name is made of for one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelNameParts {
    /// What follows a rule's prefix: the record's number as the project writes it (`INC-42`), a
    /// maintenance event's bare number (`42`), a monitor's or on-call policy's name.
    after_prefix: String,
    /// The record's own name, for a rule without a prefix. It always holds a letter: a record
    /// whose number or name has none is named after what it is (`incident-42`).
    own_name: String,
}

impl ChannelNameParts {
    /// The parts for a record of `event_type`, from what its service knows it by.
    pub(crate) fn of(event_type: WorkspaceEventType, name: &WorkspaceChannelNameSource) -> Self {
        match name {
            WorkspaceChannelNameSource::Numbered {
                number,
                number_with_prefix,
            } => Self::numbered(event_type, *number, number_with_prefix.as_deref()),
            WorkspaceChannelNameSource::Named { name } => Self::named(event_type, name),
        }
    }

    /// `forNumberedRecord`: an incident, an alert, an episode or a maintenance event.
    fn numbered(
        event_type: WorkspaceEventType,
        number: i64,
        number_with_prefix: Option<&str>,
    ) -> Self {
        let written = number_with_prefix.filter(|text| !text.is_empty());
        // A maintenance event's channel has always carried the bare number after a prefix.
        let after_prefix = if event_type == WorkspaceEventType::ScheduledMaintenance {
            number.to_string()
        } else {
            written.map_or_else(|| number.to_string(), str::to_owned)
        };
        let own = written.map_or_else(|| format!("#{number}"), str::to_owned);
        Self {
            after_prefix,
            own_name: own_name(event_type, &own),
        }
    }

    /// `forNamedRecord`: a monitor or an on-call policy.
    fn named(event_type: WorkspaceEventType, name: &str) -> Self {
        let name = name.to_lowercase();
        Self {
            own_name: own_name(event_type, &name),
            after_prefix: name,
        }
    }

    /// `forTest`: the channel a rule's test opens, named as the rule names a record's with a few
    /// random letters for the record: `prod-abcde`, or `test-abcde` for a rule without a prefix.
    pub(crate) fn for_test(random_text: &str) -> Self {
        let random = to_record_part(random_text);
        Self {
            after_prefix: random_text.to_string(),
            own_name: if random.is_empty() {
                "test".to_string()
            } else {
                format!("test-{random}")
            },
        }
    }
}

/// What a record is called in a channel name made from its kind (`RECORD_WORDS`).
fn record_word(event_type: WorkspaceEventType) -> &'static str {
    match event_type {
        WorkspaceEventType::Incident => "incident",
        WorkspaceEventType::Alert => "alert",
        WorkspaceEventType::IncidentEpisode => "incident-episode",
        WorkspaceEventType::AlertEpisode => "alert-episode",
        WorkspaceEventType::ScheduledMaintenance => "maintenance",
        WorkspaceEventType::Monitor => "monitor",
        WorkspaceEventType::OnCallDutyPolicy => "on-call-policy",
        WorkspaceEventType::SecurityCase => "security-case",
        WorkspaceEventType::SecurityHunt => "security-hunt",
        WorkspaceEventType::ServiceLevelObjective => "slo",
    }
}

/// The longest channel name the workspace takes (`getMaxLength`).
fn max_length(workspace: WorkspaceType) -> usize {
    match workspace {
        WorkspaceType::Slack | WorkspaceType::Matrix => 80,
        WorkspaceType::MicrosoftTeams => 50,
        WorkspaceType::Mattermost => 64,
    }
}

/// Text in the characters every workspace takes as they are: lowercase letters, numbers, `-` and
/// `_` (`toRecordPart`).
fn to_record_part(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        .collect()
}

/// A prefix as the workspace keeps it: Microsoft Teams also takes capital letters and spaces
/// (`toWorkspaceText`).
fn to_workspace_text(workspace: WorkspaceType, text: &str) -> String {
    if workspace == WorkspaceType::MicrosoftTeams {
        return text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || c.is_whitespace())
            .collect();
    }
    to_record_part(text)
}

/// A name in the characters of a Mattermost handle, at most 64 of them, without the separators at
/// its ends; empty when nothing is left (`toMattermostHandle`).
fn mattermost_handle(name: &str) -> String {
    let mut dashed = String::with_capacity(name.len());
    let mut in_space = false;
    for c in name.to_lowercase().chars() {
        if c.is_whitespace() {
            if !in_space {
                dashed.push('-');
            }
            in_space = true;
        } else {
            in_space = false;
            dashed.push(c);
        }
    }
    let text = to_record_part(&dashed);
    let start = text.trim_start_matches(['-', '_']);
    let cut = &start[..start.len().min(max_length(WorkspaceType::Mattermost))];
    cut.trim_end_matches(['-', '_']).to_string()
}

/// The name as the workspace takes it (`toFinalName`).
fn to_final_name(workspace: WorkspaceType, name: &str) -> String {
    match workspace {
        WorkspaceType::Slack | WorkspaceType::Matrix => name.to_string(),
        WorkspaceType::MicrosoftTeams => name
            .trim_start_matches(|c: char| c == '_' || c.is_whitespace())
            .trim_end()
            .to_string(),
        WorkspaceType::Mattermost => {
            let handle = mattermost_handle(name);
            match handle.len() {
                0 => "oneuptime".to_string(),
                1 => format!("{handle}-channel"),
                _ => handle,
            }
        }
    }
}

/// The record's own name: after what the record is when no letter is left of it (`getOwnName`).
fn own_name(event_type: WorkspaceEventType, text: &str) -> String {
    let part = to_record_part(text);
    let own = part.trim_start_matches(['-', '_']);
    if own.chars().any(|c| c.is_ascii_lowercase()) {
        return own.to_string();
    }
    let word = record_word(event_type);
    if own.is_empty() {
        word.to_string()
    } else {
        format!("{word}-{own}")
    }
}

/// The name of the channel a rule with `prefix` (empty: none) opens for a record. `attempt` 2 and
/// later is the name to try when the one before it was taken: `prod-inc-42-2` (`getChannelName`).
pub(crate) fn channel_name(
    workspace: WorkspaceType,
    prefix: &str,
    parts: &ChannelNameParts,
    attempt: usize,
) -> String {
    let max = max_length(workspace);
    let suffix = if attempt > 1 {
        format!("-{attempt}")
    } else {
        String::new()
    };
    let has_prefix = !prefix.trim().is_empty();
    let mut prefix_part = if has_prefix {
        to_workspace_text(workspace, prefix)
    } else {
        String::new()
    };
    let mut record_part = if has_prefix {
        to_record_part(&parts.after_prefix)
    } else {
        parts.own_name.clone()
    };
    // Nothing the workspace takes is left of either: the record's own name, not one it refuses.
    let whole = format!("{prefix_part}{record_part}");
    let is_nothing_left = if workspace == WorkspaceType::Mattermost {
        mattermost_handle(&whole).is_empty()
    } else {
        to_final_name(workspace, &whole).is_empty()
    };
    if is_nothing_left {
        prefix_part.clear();
        record_part.clone_from(&parts.own_name);
    }
    let length = |text: &str| text.chars().count();
    let cut = |text: &str, to: usize| text.chars().take(to).collect::<String>();
    if length(&record_part) + suffix.len() > max {
        record_part = cut(&record_part, max - suffix.len());
        prefix_part.clear();
    } else if length(&prefix_part) + length(&record_part) + suffix.len() > max {
        prefix_part = cut(&prefix_part, max - length(&record_part) - suffix.len());
    }
    to_final_name(workspace, &format!("{prefix_part}{record_part}{suffix}"))
}

/// The name as the workspace tells channels apart by it: Microsoft Teams ignores its case
/// (`isSameChannelToCreate`).
pub(crate) fn name_key(workspace: WorkspaceType, name: &str) -> String {
    match workspace {
        WorkspaceType::Slack => to_record_part(name),
        WorkspaceType::MicrosoftTeams => to_workspace_text(workspace, name).to_lowercase(),
        WorkspaceType::Mattermost => to_final_name(workspace, name),
        WorkspaceType::Matrix => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceEventType as Kind;
    use WorkspaceType as In;

    fn numbered(kind: Kind, number: i64, written: Option<&str>) -> ChannelNameParts {
        ChannelNameParts::of(
            kind,
            &WorkspaceChannelNameSource::Numbered {
                number,
                number_with_prefix: written.map(str::to_owned),
            },
        )
    }

    fn named(kind: Kind, name: &str) -> ChannelNameParts {
        ChannelNameParts::of(
            kind,
            &WorkspaceChannelNameSource::Named {
                name: name.to_string(),
            },
        )
    }

    #[test]
    fn a_channel_is_named_after_its_record() {
        for (kind, number, written, expected) in [
            (Kind::Incident, 42, Some("INC-42"), "inc-42"),
            (Kind::Incident, 42, Some("#42"), "incident-42"),
            (Kind::Incident, 42, None, "incident-42"),
            (Kind::Alert, 7, None, "alert-7"),
            (Kind::IncidentEpisode, 3, Some("IE-3"), "ie-3"),
            (Kind::AlertEpisode, 3, None, "alert-episode-3"),
            (Kind::ScheduledMaintenance, 7, Some("SM-7"), "sm-7"),
            (Kind::ScheduledMaintenance, 7, None, "maintenance-7"),
        ] {
            let parts = numbered(kind, number, written);
            assert_eq!(channel_name(In::Slack, "", &parts, 1), expected, "{kind:?}");
        }
        assert_eq!(
            channel_name(In::Slack, "", &named(Kind::Monitor, "API Health"), 1),
            "apihealth"
        );
        assert_eq!(
            channel_name(In::Slack, "", &named(Kind::Monitor, "2024"), 1),
            "monitor-2024"
        );
        assert_eq!(
            channel_name(In::Slack, "", &named(Kind::OnCallDutyPolicy, "!!!"), 1),
            "on-call-policy"
        );
    }

    #[test]
    fn a_rule_s_test_opens_a_channel_named_as_its_records_are() {
        let parts = ChannelNameParts::for_test("AbCdE");
        assert_eq!(channel_name(In::Slack, "", &parts, 1), "test-abcde");
        assert_eq!(channel_name(In::Slack, "prod-", &parts, 1), "prod-abcde");
        assert_eq!(channel_name(In::Slack, "", &parts, 2), "test-abcde-2");
        assert_eq!(
            channel_name(In::Slack, "", &ChannelNameParts::for_test("!!"), 1),
            "test"
        );
    }

    #[test]
    fn a_rule_s_prefix_goes_in_front() {
        let incident = numbered(Kind::Incident, 42, Some("INC-42"));
        assert_eq!(
            channel_name(In::Slack, "Prod-", &incident, 1),
            "prod-inc-42"
        );
        // Blank is no prefix.
        assert_eq!(channel_name(In::Slack, "  ", &incident, 1), "inc-42");
        // A maintenance event carries its bare number after a prefix.
        let event = numbered(Kind::ScheduledMaintenance, 7, Some("SM-7"));
        assert_eq!(channel_name(In::Slack, "maint-", &event, 1), "maint-7");
        // Microsoft Teams keeps capitals and spaces, and no separator in front.
        assert_eq!(
            channel_name(In::MicrosoftTeams, " _Prod War Room ", &incident, 1),
            "Prod War Room inc-42"
        );
        // Mattermost writes spaces as hyphens, and starts with a letter or a number.
        assert_eq!(
            channel_name(In::Mattermost, "-_prod", &incident, 1),
            "prodinc-42"
        );
        // Nothing a channel name takes is left of prefix and name: the record's own name.
        assert_eq!(
            channel_name(In::Slack, "!!!", &named(Kind::Monitor, "???"), 1),
            "monitor"
        );
    }

    #[test]
    fn a_name_too_long_loses_its_prefix_first_and_a_taken_one_is_tried_again() {
        let incident = numbered(Kind::Incident, 42, Some("INC-42"));
        let long = "p".repeat(100);
        for (workspace, max) in [
            (In::Slack, 80),
            (In::MicrosoftTeams, 50),
            (In::Mattermost, 64),
            (In::Matrix, 80),
        ] {
            let name = channel_name(workspace, &long, &incident, 1);
            assert_eq!(name.len(), max, "{workspace:?}");
            assert!(name.ends_with("inc-42"), "{name}");
            let third = channel_name(workspace, &long, &incident, 3);
            assert_eq!(third.len(), max, "{workspace:?}");
            assert!(third.ends_with("inc-42-3"), "{third}");
        }
        assert_eq!(channel_name(In::Slack, "", &incident, 2), "inc-42-2");
        let monitor = named(Kind::Monitor, &"m".repeat(100));
        assert_eq!(
            channel_name(In::Slack, "prod-", &monitor, 2),
            format!("{}-2", "m".repeat(78))
        );
    }

    #[test]
    fn two_names_a_workspace_takes_as_one_are_one_channel() {
        for (workspace, name, other, same) in [
            (In::Slack, "Prod-Inc-42", "prod-inc-42", true),
            (In::Slack, "prod-inc-42", "prod-inc-43", false),
            (In::MicrosoftTeams, "War Room", "war room", true),
            (In::MicrosoftTeams, "War Room", "WarRoom", false),
            (In::Mattermost, "War Room", "war-room", true),
            (In::Matrix, "War Room", "war room", false),
        ] {
            assert_eq!(
                name_key(workspace, name) == name_key(workspace, other),
                same,
                "{workspace:?} {name} {other}"
            );
        }
    }
}
