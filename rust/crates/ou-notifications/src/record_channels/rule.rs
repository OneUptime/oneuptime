//! A workspace notification rule as it is stored, and what it asks for: which records it matches,
//! where it posts, which updates, and whom its channels invite.
//!
//! A rule's JSON is what the Dashboard, the API or Terraform wrote, so every field is read with
//! care: one of another type than Node reads says nothing.
//!
//! Node: `BaseNotificationRule`, `CreateChannelNotificationRule`, `NotificationRuleUtil
//! .isRuleMatching`, `NotificationRuleUpdates`, `NotificationRuleInvites` and `SloRuleChanges`,
//! under `Common/Types/Workspace/NotificationRules`.

use std::collections::{HashMap, HashSet};

use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecordChannel, WorkspaceType,
    WorkspaceUpdateKind,
};
use serde_json::Value;
use uuid::Uuid;

use crate::rules::{does_condition_value_match, ConditionType, ConditionValue};

/// What a record holds for each condition, by the field the condition checks (`checkOn`). A field
/// the record does not have is not in it, and a condition on one never matches.
pub(crate) type RecordValues = HashMap<&'static str, ConditionValue>;

/// An SLO's condition that picks changes of its error budget policy.
const SLO_POLICY_CHANGE: &str = "Error Budget Policy Change";

/// An SLO's condition that picks changes of its status.
const SLO_STATUS_CHANGE: &str = "SLO Status Change";

/// A group of existing channels a rule posts to, in one team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExistingChannels {
    /// The Microsoft Teams team, the Mattermost team, or the workspace of a Slack Enterprise
    /// organization; none for the project's default one.
    pub(crate) team_id: Option<String>,
    /// The channels' names.
    pub(crate) names: Vec<String>,
}

/// A rule of a project, for one kind of record in one workspace.
#[derive(Debug, Clone)]
pub(crate) struct ChannelRule {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) workspace_type: WorkspaceType,
    pub(crate) event_type: WorkspaceEventType,
    /// `notificationRule`.
    pub(crate) json: Value,
    /// Whether a channel it posts in had refused its posts when it was read (`brokenSince`,
    /// #12939).
    pub(crate) is_broken: bool,
}

/// A condition type as a rule stores it (`ConditionType`).
fn condition_type(value: &str) -> Option<ConditionType> {
    Some(match value {
        "Equal To" => ConditionType::EqualTo,
        "Not Equal To" => ConditionType::NotEqualTo,
        "Greater Than" => ConditionType::GreaterThan,
        "Less Than" => ConditionType::LessThan,
        "Greater Than Or Equal To" => ConditionType::GreaterThanOrEqualTo,
        "Less Than Or Equal To" => ConditionType::LessThanOrEqualTo,
        "Contains" => ConditionType::Contains,
        "Contains Any" => ConditionType::ContainsAny,
        "Not Contains" => ConditionType::NotContains,
        "Starts With" => ConditionType::StartsWith,
        "Ends With" => ConditionType::EndsWith,
        "Is Empty" => ConditionType::IsEmpty,
        "Is Not Empty" => ConditionType::IsNotEmpty,
        "True" => ConditionType::True,
        "False" => ConditionType::False,
        "Contains All" => ConditionType::ContainsAll,
        _ => return None,
    })
}

/// An id as a rule stores it: text, or an `ObjectID` as JSON (`readId`).
fn stored_id(entry: &Value) -> Option<String> {
    entry
        .as_str()
        .or_else(|| entry.get("value").and_then(Value::as_str))
        .or_else(|| entry.get("_id").and_then(Value::as_str))
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// A condition's value: one text, or a list.
fn filter_value(value: Option<&Value>) -> Option<ConditionValue> {
    match value? {
        Value::String(text) => Some(ConditionValue::Text(text.clone())),
        Value::Array(entries) => Some(ConditionValue::List(
            entries.iter().filter_map(stored_id).collect(),
        )),
        _ => None,
    }
}

/// Whether a condition has nothing in it yet (`isEmptyCondition`).
fn is_empty_condition(filter: &Value) -> bool {
    match filter.get("value") {
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(entries)) => entries.is_empty(),
        _ => true,
    }
}

/// The names in a comma-separated list (`splitExistingChannelNames`).
fn split_names(names: Option<&Value>) -> Vec<String> {
    names
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether a message of `kinds` goes wherever the record's messages go, whatever the rules chose
/// (`isPostedEverywhere`): one that does not say what it is, a record's first message, and a video
/// call's Join button.
pub(crate) fn is_posted_everywhere(kinds: Option<&[WorkspaceUpdateKind]>) -> bool {
    kinds.is_none_or(|kinds| {
        kinds.is_empty()
            || kinds.iter().any(|kind| {
                matches!(
                    kind,
                    WorkspaceUpdateKind::Created | WorkspaceUpdateKind::VideoCallStarted
                )
            })
    })
}

/// The key updates of a kind of record: what a quiet channel hears (`KEY_UPDATE_KINDS`).
fn key_update_kinds(event_type: WorkspaceEventType) -> &'static [WorkspaceUpdateKind] {
    use WorkspaceUpdateKind as Kind;
    match event_type {
        WorkspaceEventType::Incident => &[
            Kind::ResolvedAndReopened,
            Kind::SeverityChanges,
            Kind::PublicNotes,
            Kind::Postmortem,
        ],
        WorkspaceEventType::Alert => &[Kind::ResolvedAndReopened, Kind::SeverityChanges],
        WorkspaceEventType::IncidentEpisode => &[Kind::ResolvedAndReopened, Kind::PublicNotes],
        WorkspaceEventType::AlertEpisode => &[Kind::ResolvedAndReopened],
        WorkspaceEventType::ScheduledMaintenance => &[Kind::StateChanges, Kind::PublicNotes],
        WorkspaceEventType::OnCallDutyPolicy => &[Kind::OnCallNow, Kind::NobodyOnCall],
        WorkspaceEventType::SecurityCase => &[
            Kind::PriorityReached,
            Kind::ApprovalRequested,
            Kind::ResponseTargets,
            Kind::Ai,
        ],
        WorkspaceEventType::Monitor
        | WorkspaceEventType::SecurityHunt
        | WorkspaceEventType::ServiceLevelObjective => &[],
    }
}

/// Whether a threaded update is also shown in the channel where a rule asks for key updates there
/// (`shouldBroadcastUpdate`): a critical on-call alarm, a video call, or a key update.
pub(crate) fn is_broadcast_worthy(
    event_type: WorkspaceEventType,
    kinds: Option<&[WorkspaceUpdateKind]>,
    broadcast_in_thread: bool,
) -> bool {
    broadcast_in_thread
        || kinds.is_some_and(|kinds| {
            kinds.contains(&WorkspaceUpdateKind::VideoCallStarted)
                || kinds
                    .iter()
                    .any(|kind| key_update_kinds(event_type).contains(kind))
        })
}

/// Whether the created card of this kind of record can hold a thread of its updates
/// (`canPostUpdatesInThread`).
pub(crate) fn can_thread(event_type: WorkspaceEventType) -> bool {
    matches!(
        event_type,
        WorkspaceEventType::Incident
            | WorkspaceEventType::Alert
            | WorkspaceEventType::IncidentEpisode
            | WorkspaceEventType::AlertEpisode
            | WorkspaceEventType::ScheduledMaintenance
    )
}

/// Whether `rule_id` asked for `channel`: as its first rule, or as one that shares it
/// (`isChannelOfRule`).
pub(crate) fn is_channel_of_rule(channel: &WorkspaceRecordChannel, rule_id: &str) -> bool {
    !rule_id.is_empty()
        && channel
            .notification_rule_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(rule_id))
}

/// The conditions of a rule, as its JSON holds them.
fn filters_of(rule: &Value) -> &[Value] {
    rule.get("filters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Whether a record that holds `values` matches the conditions of `rule`, the JSON of a rule for
/// records of `event_type` (`isRuleMatching`). Conditions must all match, or any one, as the rule
/// says; a rule that says neither matches nothing, and one with no conditions matches every
/// record.
///
/// An SLO's rule posts changes of its error budget policy unless it picks changes of its
/// status, and a change of one kind is matched without the other kind's condition
/// (`SloRuleChanges`).
pub(crate) fn conditions_match(
    event_type: WorkspaceEventType,
    rule: &Value,
    values: &RecordValues,
) -> bool {
    let filters = filters_of(rule);
    let ignored = if event_type == WorkspaceEventType::ServiceLevelObjective {
        let picks = |check_on: &str| {
            filters.iter().any(|filter| {
                filter.get("checkOn").and_then(Value::as_str) == Some(check_on)
                    && !is_empty_condition(filter)
            })
        };
        let is_status_change = !values
            .get(SLO_STATUS_CHANGE)
            .is_none_or(ConditionValue::is_empty);
        let is_posted = if is_status_change {
            picks(SLO_STATUS_CHANGE)
        } else {
            !picks(SLO_STATUS_CHANGE) || picks(SLO_POLICY_CHANGE)
        };
        if !is_posted {
            return false;
        }
        Some(if is_status_change {
            SLO_POLICY_CHANGE
        } else {
            SLO_STATUS_CHANGE
        })
    } else {
        None
    };
    let filters: Vec<&Value> = filters
        .iter()
        .filter(|filter| {
            ignored.is_none() || filter.get("checkOn").and_then(Value::as_str) != ignored
        })
        .collect();
    if filters.is_empty() {
        return true;
    }
    // A condition without a type is passed over.
    let mut results = filters.iter().filter_map(|filter| {
        let condition = filter
            .get("conditionType")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())?;
        let value = filter
            .get("checkOn")
            .and_then(Value::as_str)
            .and_then(|check_on| values.get(check_on));
        Some(condition_type(condition).is_some_and(|condition| {
            does_condition_value_match(value, condition, filter_value(filter.get("value")).as_ref())
        }))
    });
    match rule.get("filterCondition").and_then(Value::as_str) {
        Some("All") => results.all(|is_matched| is_matched),
        Some("Any") => results.any(|is_matched| is_matched),
        _ => false,
    }
}

impl ChannelRule {
    fn flag(&self, key: &str) -> bool {
        self.json.get(key).and_then(Value::as_bool) == Some(true)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.json
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }

    fn ids(&self, key: &str) -> Vec<String> {
        let stored = self.json.get(key).and_then(Value::as_array);
        let mut known: HashSet<String> = HashSet::new();
        stored
            .into_iter()
            .flatten()
            .filter_map(stored_id)
            .filter(|id| known.insert(id.to_ascii_lowercase()))
            .collect()
    }

    /// Whether one of its conditions checks `check_on`: a field no rule checks is not read.
    pub(crate) fn checks(&self, check_on: &str) -> bool {
        filters_of(&self.json)
            .iter()
            .any(|filter| filter.get("checkOn").and_then(Value::as_str) == Some(check_on))
    }

    /// Whether a record that holds `values` matches its conditions ([`conditions_match`]).
    pub(crate) fn matches(&self, values: &RecordValues) -> bool {
        conditions_match(self.event_type, &self.json, values)
    }

    /// Whether it opens a channel for each record it matches.
    pub(crate) fn creates_channel(&self) -> bool {
        self.flag("shouldCreateNewChannel")
    }

    /// The prefix of its channels' names, as it is stored; empty for none (`getPrefix`).
    pub(crate) fn prefix(&self) -> &str {
        self.json
            .get("newChannelTemplateName")
            .and_then(Value::as_str)
            .filter(|prefix| !prefix.trim().is_empty())
            .unwrap_or_default()
    }

    /// The team its channels are opened in; none for the project's default one.
    pub(crate) fn team_to_create_in(&self) -> Option<&str> {
        self.text("teamToCreateChannelIn")
    }

    /// Whether its channels are archived once their record is over.
    pub(crate) fn archives_channel(&self) -> bool {
        self.flag("archiveChannelAutomatically")
    }

    /// Whether its channels' topic says where the record stands: on unless it is switched off.
    pub(crate) fn keeps_topic(&self) -> bool {
        self.json
            .get("keepChannelTopicUpToDate")
            .and_then(Value::as_bool)
            != Some(false)
    }

    /// The existing channels it posts to, by the team they are in (`getExistingTeamChannelGroups`).
    pub(crate) fn existing_channels(&self) -> Vec<ExistingChannels> {
        if !self.flag("shouldPostToExistingChannel") {
            return Vec::new();
        }
        let team = |team: Option<&Value>| {
            team.and_then(Value::as_str)
                .map(str::trim)
                .filter(|team| !team.is_empty())
                .map(str::to_owned)
        };
        let first = ExistingChannels {
            team_id: team(self.json.get("existingTeam")),
            names: split_names(self.json.get("existingChannelNames")),
        };
        std::iter::once(first)
            .chain(
                self.json
                    .get("additionalExistingTeamChannels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|entry| ExistingChannels {
                        team_id: team(entry.get("teamId")),
                        names: split_names(entry.get("channelNames")),
                    }),
            )
            .filter(|group| !group.names.is_empty())
            .collect()
    }

    /// The Microsoft Teams chats it posts to, by their ids. Chats are only in Microsoft Teams.
    pub(crate) fn existing_chat_ids(&self) -> Vec<String> {
        if self.workspace_type != WorkspaceType::MicrosoftTeams
            || !self.flag("shouldPostToExistingChat")
        {
            return Vec::new();
        }
        self.ids("existingChatIds")
    }

    /// Whether it posts a message of `kinds` (`wantsUpdate`): one posted everywhere, or one of the
    /// updates it chose. A rule with no list posts every update.
    pub(crate) fn wants_update(&self, kinds: Option<&[WorkspaceUpdateKind]>) -> bool {
        let Some(kinds) = kinds.filter(|_| !is_posted_everywhere(kinds)) else {
            return true;
        };
        self.json
            .get("updatesToPost")
            .and_then(Value::as_array)
            .is_none_or(|chosen| {
                kinds
                    .iter()
                    .any(|kind| chosen.iter().any(|c| c.as_str() == Some(kind.as_str())))
            })
    }

    /// Whether a hand-off's line mentions the person who comes on call: only where it posts who is
    /// on call now (`isMentioningWhoIsOnCall`).
    pub(crate) fn mentions_who_is_on_call(&self) -> bool {
        self.flag("shouldMentionWhoIsOnCall")
            && self.wants_update(Some(&[WorkspaceUpdateKind::OnCallNow]))
    }

    /// Whether follow-up updates go in the thread of the record's first message, in existing
    /// channels.
    pub(crate) fn posts_in_thread(&self) -> bool {
        self.flag("shouldPostUpdatesInThread")
    }

    /// Whether key updates posted in a thread are also shown in the channel.
    pub(crate) fn broadcasts_key_updates(&self) -> bool {
        self.posts_in_thread() && self.flag("shouldBroadcastKeyUpdatesInChannel")
    }

    /// The people its channels invite by name (`inviteUsersToNewChannel`).
    pub(crate) fn invited_users(&self) -> Vec<String> {
        self.ids("inviteUsersToNewChannel")
    }

    /// The teams whose members its channels invite (`inviteTeamsToNewChannel`).
    pub(crate) fn invited_teams(&self) -> Vec<String> {
        self.ids("inviteTeamsToNewChannel")
    }

    /// The on-call schedules whose person on call joins its channels (`getOnCallScheduleIds`).
    pub(crate) fn invited_schedules(&self) -> Vec<Uuid> {
        self.ids("inviteOnCallSchedulesToNewChannel")
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect()
    }

    /// Whether it adds the people `reason` names to the channels it opens (`isInviting`): its
    /// switch for them is on. A rule that does not say whether it adds the people given a role adds
    /// them when it adds the owners or the people paged. Only incidents and their episodes give
    /// roles, and only they, alerts and alert episodes page.
    pub(crate) fn invites(&self, reason: WorkspaceInviteReason) -> bool {
        use WorkspaceEventType as Kind;
        let gives_roles = matches!(self.event_type, Kind::Incident | Kind::IncidentEpisode);
        let pages = gives_roles || matches!(self.event_type, Kind::Alert | Kind::AlertEpisode);
        let owners =
            self.event_type.has_record_channels() && self.flag("shouldInviteOwnersToNewChannel");
        let on_call = pages && self.flag("shouldAutomaticallyInviteOnCallUsersToNewChannel");
        match reason {
            WorkspaceInviteReason::Owners => owners,
            WorkspaceInviteReason::OnCall => on_call,
            WorkspaceInviteReason::Roles => {
                gives_roles
                    && self
                        .json
                        .get("shouldInviteIncidentRolesToNewChannel")
                        .and_then(Value::as_bool)
                        .unwrap_or(owners || on_call)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use WorkspaceEventType as Kind;
    use WorkspaceInviteReason as Why;
    use WorkspaceUpdateKind as Update;

    fn rule_of(event_type: WorkspaceEventType, json: Value) -> ChannelRule {
        ChannelRule {
            id: "rule".to_string(),
            name: "Rule".to_string(),
            workspace_type: WorkspaceType::Slack,
            event_type,
            json,
            is_broken: false,
        }
    }

    fn text(value: &str) -> ConditionValue {
        ConditionValue::Text(value.to_string())
    }

    fn list(values: &[&str]) -> ConditionValue {
        ConditionValue::List(values.iter().map(|value| (*value).to_string()).collect())
    }

    /// An incident of severity "critical", labelled "eu" and "db", owned by "platform".
    fn incident() -> RecordValues {
        RecordValues::from([
            ("Incident Title", text("Checkout is down")),
            ("Incident Severity", text("critical")),
            ("Incident Labels", list(&["eu", "db"])),
            ("Incident Owner", list(&["platform"])),
            ("Monitors", list(&[])),
        ])
    }

    fn filter(check_on: &str, condition: &str, value: Value) -> Value {
        json!({ "checkOn": check_on, "conditionType": condition, "value": value })
    }

    #[test]
    fn a_rule_matches_the_records_its_conditions_describe() {
        let severity = |id: &str| filter("Incident Severity", "Contains Any", json!([id]));
        let labels = |condition: &str, ids: Value| filter("Incident Labels", condition, ids);
        for (how, filters, is_match) in [
            ("All", vec![], true),
            ("All", vec![severity("critical")], true),
            ("All", vec![severity("minor")], false),
            // A condition on a field the record does not have matches nothing, whatever it asks.
            (
                "All",
                vec![filter("Alert Severity", "Not Contains", json!(["minor"]))],
                false,
            ),
            (
                "All",
                vec![filter("Nonsense", "Contains", json!("x"))],
                false,
            ),
            (
                "All",
                vec![labels("Contains Any", json!(["db", "us"]))],
                true,
            ),
            (
                "All",
                vec![labels("Contains All", json!(["db", "us"]))],
                false,
            ),
            ("All", vec![labels("Not Contains", json!(["us"]))], true),
            (
                "All",
                vec![filter("Incident Owner", "Contains Any", json!(["billing"]))],
                false,
            ),
            (
                "All",
                vec![filter("Monitors", "Contains Any", json!(["m1"]))],
                false,
            ),
            // Letter case counts.
            (
                "All",
                vec![filter("Incident Title", "Contains", json!("checkout"))],
                false,
            ),
            ("All", vec![severity("critical"), severity("minor")], false),
            ("Any", vec![severity("critical"), severity("minor")], true),
            ("Any", vec![severity("major"), severity("minor")], false),
            // Neither all nor any: nothing.
            ("", vec![severity("critical")], false),
        ] {
            let rule = rule_of(
                Kind::Incident,
                json!({ "filterCondition": how, "filters": filters }),
            );
            assert_eq!(rule.matches(&incident()), is_match, "{how} {filters:?}");
        }
        // A condition nobody gave a type is passed over.
        let half_made = json!({ "checkOn": "Incident Severity", "value": ["minor"] });
        let rule = rule_of(
            Kind::Incident,
            json!({ "filterCondition": "All", "filters": [half_made] }),
        );
        assert!(rule.matches(&incident()));
        // An id stored as an ObjectID is the same id.
        let rule = rule_of(
            Kind::Incident,
            json!({
                "filterCondition": "All",
                "filters": [filter(
                    "Incident Labels",
                    "Contains Any",
                    json!([{ "_type": "ObjectID", "value": "eu" }]),
                )],
            }),
        );
        assert!(rule.matches(&incident()));
    }

    #[test]
    fn an_slo_s_rule_posts_the_kind_of_change_it_picks() {
        let policy = filter(SLO_POLICY_CHANGE, "Contains Any", json!(["Entered a tier"]));
        let status = filter(SLO_STATUS_CHANGE, "Contains Any", json!(["Became At Risk"]));
        let empty = filter(SLO_STATUS_CHANGE, "Contains Any", json!([]));
        let policy_moved = RecordValues::from([
            (SLO_POLICY_CHANGE, list(&["Entered a tier"])),
            (SLO_STATUS_CHANGE, list(&[])),
        ]);
        let status_moved = RecordValues::from([
            (SLO_POLICY_CHANGE, list(&[])),
            (SLO_STATUS_CHANGE, list(&["Became At Risk"])),
        ]);
        for (filters, on_policy, on_status) in [
            (vec![], true, false),
            (vec![policy.clone()], true, false),
            (vec![status.clone()], false, true),
            (vec![policy, status], true, true),
            (vec![empty], true, false),
        ] {
            let rule = rule_of(
                Kind::ServiceLevelObjective,
                json!({ "filterCondition": "All", "filters": filters }),
            );
            assert_eq!(rule.matches(&policy_moved), on_policy, "{filters:?}");
            assert_eq!(rule.matches(&status_moved), on_status, "{filters:?}");
        }
    }

    #[test]
    fn a_rule_names_its_existing_channels_by_team_and_its_chats() {
        let json = json!({
            "shouldPostToExistingChannel": true,
            "existingTeam": " T1 ",
            "existingChannelNames": "ops, , war room",
            "additionalExistingTeamChannels": [
                { "teamId": "T2", "channelNames": "general" },
                { "teamId": "T3", "channelNames": " " },
                null,
            ],
            "shouldPostToExistingChat": true,
            "existingChatIds": ["19:a", "", "19:a", "19:b"],
        });
        let mut rule = rule_of(Kind::Incident, json.clone());
        let group = |team: &str, names: &[&str]| ExistingChannels {
            team_id: Some(team.to_string()),
            names: names.iter().map(|name| (*name).to_string()).collect(),
        };
        assert_eq!(
            rule.existing_channels(),
            [group("T1", &["ops", "war room"]), group("T2", &["general"])]
        );
        assert!(rule.existing_chat_ids().is_empty(), "Slack has no chats");
        rule.workspace_type = WorkspaceType::MicrosoftTeams;
        assert_eq!(rule.existing_chat_ids(), ["19:a", "19:b"]);
        // Switched off, what it names is not posted to.
        let mut off = json;
        off["shouldPostToExistingChannel"] = json!(false);
        off["shouldPostToExistingChat"] = json!(false);
        rule.json = off;
        assert!(rule.existing_channels().is_empty());
        assert!(rule.existing_chat_ids().is_empty());
    }

    #[test]
    fn a_rule_posts_the_updates_it_chose() {
        let chosen = rule_of(
            Kind::Incident,
            json!({ "updatesToPost": ["ResolvedAndReopened", "AI"] }),
        );
        let every = rule_of(Kind::Incident, json!({ "updatesToPost": null }));
        let none = rule_of(Kind::Incident, json!({ "updatesToPost": [] }));
        for (kinds, by_chosen, by_none) in [
            (None, true, true),
            (Some(&[Update::Created][..]), true, true),
            (Some(&[Update::VideoCallStarted][..]), true, true),
            (Some(&[Update::ResolvedAndReopened][..]), true, false),
            (Some(&[Update::Edits, Update::Ai][..]), true, false),
            (Some(&[Update::PrivateNotes][..]), false, false),
        ] {
            assert_eq!(chosen.wants_update(kinds), by_chosen, "{kinds:?}");
            assert_eq!(none.wants_update(kinds), by_none, "{kinds:?}");
            assert!(every.wants_update(kinds), "{kinds:?}");
        }
        let mentions =
            |json: Value| rule_of(Kind::OnCallDutyPolicy, json).mentions_who_is_on_call();
        assert!(mentions(json!({ "shouldMentionWhoIsOnCall": true })));
        assert!(!mentions(json!({})));
        assert!(!mentions(
            json!({ "shouldMentionWhoIsOnCall": true, "updatesToPost": ["Overrides"] })
        ));
    }

    #[test]
    fn a_threaded_update_is_shown_in_the_channel_when_it_is_a_key_one() {
        for (kind, kinds, alarm, is_shown) in [
            (
                Kind::Incident,
                Some(&[Update::SeverityChanges][..]),
                false,
                true,
            ),
            (
                Kind::Incident,
                Some(&[Update::PrivateNotes][..]),
                false,
                false,
            ),
            (Kind::Incident, Some(&[Update::Paging][..]), true, true),
            (Kind::Alert, Some(&[Update::PublicNotes][..]), false, false),
            (
                Kind::Alert,
                Some(&[Update::VideoCallStarted][..]),
                false,
                true,
            ),
            (
                Kind::ScheduledMaintenance,
                Some(&[Update::StateChanges][..]),
                false,
                true,
            ),
            (Kind::Incident, None, false, false),
        ] {
            assert_eq!(
                is_broadcast_worthy(kind, kinds, alarm),
                is_shown,
                "{kind:?} {kinds:?}"
            );
        }
        let both = json!({
            "shouldPostUpdatesInThread": true,
            "shouldBroadcastKeyUpdatesInChannel": true,
        });
        assert!(rule_of(Kind::Incident, both).broadcasts_key_updates());
        let no_thread = json!({ "shouldBroadcastKeyUpdatesInChannel": true });
        assert!(!rule_of(Kind::Incident, no_thread).broadcasts_key_updates());
        assert!(can_thread(Kind::AlertEpisode) && !can_thread(Kind::Monitor));
    }

    #[test]
    fn a_rule_invites_the_people_its_switches_name() {
        let on = |switches: &[&str]| {
            Value::Object(
                switches
                    .iter()
                    .map(|switch| ((*switch).to_string(), json!(true)))
                    .collect(),
            )
        };
        let owners = on(&["shouldInviteOwnersToNewChannel"]);
        let on_call = on(&["shouldAutomaticallyInviteOnCallUsersToNewChannel"]);
        let roles = on(&["shouldInviteIncidentRolesToNewChannel"]);
        let no_roles = json!({
            "shouldInviteOwnersToNewChannel": true,
            "shouldInviteIncidentRolesToNewChannel": false,
        });
        for (rule, kind, why, invites) in [
            (&owners, Kind::Monitor, Why::Owners, true),
            (&owners, Kind::OnCallDutyPolicy, Why::Owners, true),
            (&owners, Kind::SecurityCase, Why::Owners, false),
            (&on_call, Kind::Monitor, Why::Owners, false),
            (&on_call, Kind::Alert, Why::OnCall, true),
            (&on_call, Kind::ScheduledMaintenance, Why::OnCall, false),
            (&roles, Kind::IncidentEpisode, Why::Roles, true),
            (&roles, Kind::AlertEpisode, Why::Roles, false),
            (&roles, Kind::Incident, Why::Owners, false),
            // A rule that does not say adds the roles with the owners or the people paged.
            (&owners, Kind::Incident, Why::Roles, true),
            (&on_call, Kind::IncidentEpisode, Why::Roles, true),
            (&no_roles, Kind::Incident, Why::Roles, false),
            (&Value::Null, Kind::Incident, Why::Roles, false),
        ] {
            assert_eq!(
                rule_of(kind, rule.clone()).invites(why),
                invites,
                "{rule} {kind:?} {why:?}"
            );
        }
    }

    #[test]
    fn a_rule_s_channel_options_are_read_as_node_reads_them() {
        let rule = rule_of(
            Kind::Incident,
            json!({
                "shouldCreateNewChannel": true,
                "newChannelTemplateName": "Prod ",
                "teamToCreateChannelIn": " T9 ",
                "archiveChannelAutomatically": true,
                "inviteUsersToNewChannel": ["u1", { "_type": "ObjectID", "value": "u2" }, "U1"],
                "inviteTeamsToNewChannel": ["t1"],
                "inviteOnCallSchedulesToNewChannel": [
                    "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4",
                    "not an id",
                ],
            }),
        );
        assert!(rule.creates_channel() && rule.archives_channel() && rule.keeps_topic());
        assert_eq!(rule.prefix(), "Prod ");
        assert_eq!(rule.team_to_create_in(), Some("T9"));
        assert_eq!(rule.invited_users(), ["u1", "u2"]);
        assert_eq!(rule.invited_teams(), ["t1"]);
        assert_eq!(rule.invited_schedules().len(), 1);
        let bare = rule_of(
            Kind::Incident,
            json!({
                "shouldCreateNewChannel": "true",
                "newChannelTemplateName": "  ",
                "keepChannelTopicUpToDate": false,
            }),
        );
        assert!(!bare.creates_channel() && !bare.archives_channel() && !bare.keeps_topic());
        assert_eq!(bare.prefix(), "");
        assert_eq!(bare.team_to_create_in(), None);
    }

    #[test]
    fn condition_type_parses_every_supported_operator_and_rejects_unknown() {
        for (raw, expected) in [
            ("Equal To", Some(ConditionType::EqualTo)),
            ("Not Equal To", Some(ConditionType::NotEqualTo)),
            ("Greater Than", Some(ConditionType::GreaterThan)),
            ("Less Than", Some(ConditionType::LessThan)),
            (
                "Greater Than Or Equal To",
                Some(ConditionType::GreaterThanOrEqualTo),
            ),
            (
                "Less Than Or Equal To",
                Some(ConditionType::LessThanOrEqualTo),
            ),
            ("Contains", Some(ConditionType::Contains)),
            ("Contains Any", Some(ConditionType::ContainsAny)),
            ("Not Contains", Some(ConditionType::NotContains)),
            ("Starts With", Some(ConditionType::StartsWith)),
            ("Ends With", Some(ConditionType::EndsWith)),
            ("Is Empty", Some(ConditionType::IsEmpty)),
            ("Is Not Empty", Some(ConditionType::IsNotEmpty)),
            ("True", Some(ConditionType::True)),
            ("False", Some(ConditionType::False)),
            ("Contains All", Some(ConditionType::ContainsAll)),
            ("Unknown Op", None),
        ] {
            assert_eq!(condition_type(raw), expected, "{raw}");
        }
        assert_eq!(
            stored_id(&json!({"_id": " id-1 "})).as_deref(),
            Some("id-1")
        );
        assert_eq!(stored_id(&json!(123)), None);
        assert!(filter_value(Some(&json!(true))).is_none());
    }

    #[test]
    fn many_people_of_a_rule_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = [ids.as_slice(), &[ids[10].to_uppercase()]].concat();
        let rule = rule_of(Kind::Incident, json!({ "inviteUsers": twice }));
        assert_eq!(rule.ids("inviteUsers"), ids);
    }
}
