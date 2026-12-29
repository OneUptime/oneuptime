//! Where a message about a record goes (Node's `WorkspaceNotificationRuleService
//! .getMessageDestinations` and `getMessageDestinationsWanting`).
//!
//! - The channels OneUptime opened for the record, by their ids: a channel's name can change.
//! - The existing channels the record's matching rules name, by their names.
//! - The Microsoft Teams chats those rules name.
//!
//! A message that says which updates it is goes only where a rule wants one of them: a record's
//! channel when a rule it was opened for does, an existing channel or chat when a matching rule
//! that names it does. Of the record's description it says there as much as the one of these rules
//! asks for that asks for the most.

use std::collections::HashSet;

use ou_db_pg::workspace_messaging::{
    DescriptionToPost, WorkspaceEventType, WorkspaceMessage, WorkspaceRecordChannel, WorkspaceType,
    WorkspaceUpdateKind,
};

use super::rule::{is_broadcast_worthy, is_channel_of_rule, ChannelRule};

/// The place itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    /// A channel, by its id.
    ChannelId(String),
    /// A channel, by its name.
    ChannelName(String),
    /// A Microsoft Teams chat, by its id.
    Chat(String),
}

/// A place a message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) workspace_type: WorkspaceType,
    /// The team the channel is in: a Microsoft Teams or Mattermost team, or a workspace of a Slack
    /// Enterprise organization; none for the project's default one.
    pub(crate) team_id: Option<String>,
    pub(crate) place: Place,
    /// The rules that name it, for an existing channel or a chat.
    pub(crate) rule_ids: Vec<String>,
    /// Whether updates go in the thread of the record's first message there: only when every rule
    /// that names the channel asks for it.
    pub(crate) in_thread: bool,
    /// Whether a key update posted in the thread is also shown in the channel.
    pub(crate) broadcasts: bool,
    /// How much of the record's description a message says there.
    pub(crate) description: DescriptionToPost,
}

/// A place as one value: two destinations with the same key are the same channel or chat
/// (`getDestinationKey`).
pub(crate) type DestinationKey = (WorkspaceType, Option<String>, Place);

impl Destination {
    /// Whether it is a channel OneUptime opened for the record, not one a rule names.
    pub(crate) fn is_of_record(&self) -> bool {
        matches!(self.place, Place::ChannelId(_))
    }

    pub(crate) fn key(&self) -> DestinationKey {
        (
            self.workspace_type,
            self.team_id.clone(),
            self.place.clone(),
        )
    }
}

/// The team a channel is in, from its workspace and the team a rule names: the project's default
/// one where it names none, and none where the project's connection has only one (`workspaceOf`).
pub(crate) type TeamOf<'a> = &'a (dyn Fn(WorkspaceType, Option<&str>) -> Option<String> + Sync);

/// What decides where a record's messages go.
#[derive(Clone, Copy)]
pub(crate) struct Routing<'a> {
    pub(crate) event_type: WorkspaceEventType,
    /// The project's rules for this kind of record.
    pub(crate) rules: &'a [ChannelRule],
    /// Those of them the record matches now.
    pub(crate) matching: &'a [&'a ChannelRule],
    /// The channels OneUptime opened for the record.
    pub(crate) channels: &'a [WorkspaceRecordChannel],
    /// Tells two channels of one name apart.
    pub(crate) team_of: TeamOf<'a>,
}

/// A test a rule must pass beside wanting the message.
type RuleTest = fn(&ChannelRule) -> bool;

/// Which of a record's places a message may go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Among {
    All,
    /// Only the channels OneUptime opened for the record.
    RecordChannels,
}

impl Routing<'_> {
    /// How much of the record's description a message of `kinds` says in `channel`, one OneUptime
    /// opened for the record; `None` where it is not posted (`isWantedInChannel`). A channel kept
    /// before its rules were, or whose rules were all deleted since, gets every message in full,
    /// but none only a rule's own test lets through.
    fn wanted_in(
        &self,
        channel: &WorkspaceRecordChannel,
        kinds: Option<&[WorkspaceUpdateKind]>,
        test: Option<RuleTest>,
    ) -> Option<DescriptionToPost> {
        let mut of_channel = self
            .rules
            .iter()
            .filter(|rule| {
                rule.workspace_type == channel.workspace_type
                    && is_channel_of_rule(channel, &rule.id)
            })
            .peekable();
        if of_channel.peek().is_none() {
            return test.is_none().then_some(DescriptionToPost::Full);
        }
        of_channel
            .filter(|rule| rule.wants_update(kinds) && test.is_none_or(|test| test(rule)))
            .map(ChannelRule::description)
            .max()
    }

    /// Every place a message of `kinds` goes.
    fn places(
        &self,
        kinds: Option<&[WorkspaceUpdateKind]>,
        among: Among,
        test: Option<RuleTest>,
    ) -> Vec<Destination> {
        let mut places: Vec<Destination> = Vec::new();
        for channel in self.channels {
            let Some(description) = self.wanted_in(channel, kinds, test) else {
                continue;
            };
            let place = Destination {
                workspace_type: channel.workspace_type,
                team_id: channel.team_id.clone(),
                place: Place::ChannelId(channel.id.clone()),
                rule_ids: Vec::new(),
                in_thread: false,
                broadcasts: false,
                description,
            };
            match places.iter_mut().find(|known| known.key() == place.key()) {
                Some(known) => known.description = known.description.max(description),
                None => places.push(place),
            }
        }
        if among == Among::RecordChannels {
            return places;
        }
        // Existing channels of every rule first, then the chats, as Node sends them.
        let wanting = || {
            self.matching
                .iter()
                .filter(|rule| rule.wants_update(kinds) && test.is_none_or(|test| test(rule)))
        };
        let first_shared = places.len();
        let in_team = |workspace: WorkspaceType, team: &Option<String>| {
            (self.team_of)(workspace, team.as_deref())
        };
        for rule in wanting() {
            for group in rule.existing_channels() {
                for name in group.names {
                    let place = Place::ChannelName(name);
                    let known = places[first_shared..].iter_mut().find(|known| {
                        known.workspace_type == rule.workspace_type
                            && known.place == place
                            && in_team(rule.workspace_type, &known.team_id)
                                == in_team(rule.workspace_type, &group.team_id)
                    });
                    let threads = self.event_type.can_post_in_thread() && rule.posts_in_thread();
                    match known {
                        Some(known) => {
                            // One rule that asks for separate messages keeps the channel so.
                            known.in_thread &= threads;
                            known.broadcasts |= rule.broadcasts_key_updates();
                            known.description = known.description.max(rule.description());
                            if !known.rule_ids.contains(&rule.id) {
                                known.rule_ids.push(rule.id.clone());
                            }
                        }
                        None => places.push(Destination {
                            workspace_type: rule.workspace_type,
                            team_id: group.team_id.clone(),
                            place,
                            rule_ids: vec![rule.id.clone()],
                            in_thread: threads,
                            broadcasts: rule.broadcasts_key_updates(),
                            description: rule.description(),
                        }),
                    }
                }
            }
        }
        for rule in wanting() {
            for chat in rule.existing_chat_ids() {
                let place = Place::Chat(chat);
                match places[first_shared..]
                    .iter_mut()
                    .find(|known| known.place == place)
                {
                    Some(known) => {
                        known.description = known.description.max(rule.description());
                        if !known.rule_ids.contains(&rule.id) {
                            known.rule_ids.push(rule.id.clone());
                        }
                    }
                    None => places.push(Destination {
                        workspace_type: rule.workspace_type,
                        team_id: None,
                        place,
                        rule_ids: vec![rule.id.clone()],
                        in_thread: false,
                        broadcasts: false,
                        description: rule.description(),
                    }),
                }
            }
        }
        places
    }

    /// The places `message` goes, as one of several messages about one change, each said for the
    /// channels that want it said that way: where a rule wants one of its `update_kinds`; when
    /// given, only where a rule also wants one of its `also_wanted_update_kinds` and none wants one
    /// of its `not_wanted_update_kinds`; and for a hand-off line said with the person on call
    /// mentioned and without (`mentioning`), only where a rule that wants it mentions them, or only
    /// where none does. A record's first message is never threaded.
    pub(crate) fn destinations(&self, message: &WorkspaceMessage) -> Vec<Destination> {
        let among = if message.only_record_channels {
            Among::RecordChannels
        } else {
            Among::All
        };
        let kinds = message.update_kinds.as_deref();
        let mut places = self.places(kinds, among, None);
        if places.is_empty() {
            return places;
        }
        let keys = |kinds: Option<&[WorkspaceUpdateKind]>, test: Option<RuleTest>| {
            self.places(kinds, Among::All, test)
                .iter()
                .map(Destination::key)
                .collect::<HashSet<_>>()
        };
        let wanting = |kinds: &Option<Vec<WorkspaceUpdateKind>>| {
            kinds
                .as_deref()
                .filter(|kinds| !kinds.is_empty())
                .map(|kinds| keys(Some(kinds), None))
        };
        let also_wanted = wanting(&message.also_wanted_update_kinds);
        let not_wanted = wanting(&message.not_wanted_update_kinds);
        let mentioning = message.mentioning.map(|is_on| {
            (
                is_on,
                keys(kinds, Some(ChannelRule::mentions_who_is_on_call)),
            )
        });
        places.retain(|place| {
            let key = place.key();
            also_wanted
                .as_ref()
                .is_none_or(|wanted| wanted.contains(&key))
                && not_wanted
                    .as_ref()
                    .is_none_or(|wanted| !wanted.contains(&key))
                && mentioning
                    .as_ref()
                    .is_none_or(|(is_on, mentioned)| mentioned.contains(&key) == *is_on)
        });
        let is_worthy = is_broadcast_worthy(self.event_type, kinds, message.broadcast_in_thread);
        for place in &mut places {
            place.in_thread &= !message.announces_record;
            place.broadcasts &= place.in_thread && is_worthy;
        }
        places
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::workspace_messaging::WorkspaceRecord;
    use serde_json::{json, Value};
    use WorkspaceUpdateKind as Update;

    fn rule(id: &str, workspace: WorkspaceType, json: Value) -> ChannelRule {
        ChannelRule {
            id: id.to_string(),
            name: id.to_string(),
            workspace_type: workspace,
            event_type: WorkspaceEventType::Incident,
            json,
            is_broken: false,
        }
    }

    fn existing(names: &str, extra: &Value) -> Value {
        let mut json = json!({
            "shouldPostToExistingChannel": true,
            "existingChannelNames": names,
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            json[key] = value.clone();
        }
        json
    }

    fn message(kinds: &[WorkspaceUpdateKind]) -> WorkspaceMessage {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i");
        let mut message = WorkspaceMessage::new(record, "said");
        message.update_kinds = Some(kinds.to_vec());
        message
    }

    /// The places, as "channel", "#name", "chat" with their team.
    fn said_in(places: &[Destination]) -> Vec<String> {
        places
            .iter()
            .map(|place| {
                let name = match &place.place {
                    Place::ChannelId(id) => id.clone(),
                    Place::ChannelName(name) => format!("#{name}"),
                    Place::Chat(id) => format!("chat {id}"),
                };
                match &place.team_id {
                    Some(team) => format!("{name} in {team}"),
                    None => name,
                }
            })
            .collect()
    }

    fn route(
        rules: &[ChannelRule],
        channels: &[WorkspaceRecordChannel],
        message: &WorkspaceMessage,
    ) -> Vec<Destination> {
        let matching: Vec<&ChannelRule> = rules.iter().collect();
        Routing {
            event_type: WorkspaceEventType::Incident,
            rules,
            matching: &matching,
            channels,
            team_of: &|workspace, team| match workspace {
                // A project connected to one Slack workspace has no other to name.
                WorkspaceType::Slack => None,
                WorkspaceType::Mattermost => Some(team.unwrap_or("default").to_string()),
                _ => team.map(str::to_string),
            },
        }
        .destinations(message)
    }

    #[test]
    fn a_message_goes_to_the_record_s_channels_then_to_its_rules_channels_and_chats() {
        let rules = [
            rule(
                "a",
                WorkspaceType::Slack,
                existing("ops, war-room", &json!({})),
            ),
            rule(
                "b",
                WorkspaceType::Slack,
                existing("ops", &json!({ "existingTeam": "T9" })),
            ),
            rule(
                "c",
                WorkspaceType::MicrosoftTeams,
                existing(
                    "General",
                    &json!({
                        "existingTeam": "T1",
                        "additionalExistingTeamChannels": [
                            { "teamId": "T2", "channelNames": "General" },
                        ],
                        "shouldPostToExistingChat": true,
                        "existingChatIds": ["19:x"],
                    }),
                ),
            ),
            rule("d", WorkspaceType::Mattermost, existing("town", &json!({}))),
            rule(
                "e",
                WorkspaceType::Mattermost,
                existing("town", &json!({ "existingTeam": "default" })),
            ),
        ];
        let own = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C1", "inc-42");
        let channels = [own.clone(), own];
        let places = route(&rules, &channels, &message(&[Update::StateChanges]));
        assert_eq!(
            said_in(&places),
            [
                "C1",
                "#ops",
                "#war-room",
                "#General in T1",
                "#General in T2",
                "#town",
                "chat 19:x",
            ]
        );
        assert_eq!(places[1].rule_ids, ["a", "b"]);
        // Only the record's own channels.
        let mut own_only = message(&[Update::StateChanges]);
        own_only.only_record_channels = true;
        assert_eq!(said_in(&route(&rules, &channels, &own_only)), ["C1"]);
    }

    #[test]
    fn a_channel_hears_the_updates_one_of_its_rules_chose() {
        let quiet = json!({ "updatesToPost": ["ResolvedAndReopened"] });
        let rules = [
            rule(
                "quiet",
                WorkspaceType::Slack,
                existing("exec, both", &quiet),
            ),
            rule(
                "every",
                WorkspaceType::Slack,
                existing("ops, both", &json!({})),
            ),
        ];
        let mut of_quiet = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C1", "inc");
        of_quiet.notification_rule_ids = vec!["quiet".to_string()];
        let mut of_deleted = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C2", "old");
        of_deleted.notification_rule_ids = vec!["deleted".to_string()];
        let channels = [of_quiet, of_deleted];
        let heard =
            |kinds: &[WorkspaceUpdateKind]| said_in(&route(&rules, &channels, &message(kinds)));
        assert_eq!(heard(&[Update::PrivateNotes]), ["C2", "#ops", "#both"]);
        assert_eq!(
            heard(&[Update::ResolvedAndReopened]),
            ["C1", "C2", "#exec", "#both", "#ops"]
        );
        assert_eq!(
            heard(&[Update::Created]),
            ["C1", "C2", "#exec", "#both", "#ops"]
        );
    }

    #[test]
    fn a_channel_reads_as_much_of_a_description_as_one_of_its_rules_asks_for() {
        use DescriptionToPost::{FirstLines, Full, None as Nothing};
        let short = json!({ "descriptionToPost": "FirstLines" });
        let without = json!({ "descriptionToPost": "None", "updatesToPost": [] });
        let on_slack = |id: &str, json: Value| rule(id, WorkspaceType::Slack, json);
        let in_chat = |id: &str, chosen: &str| {
            let json = json!({
                "shouldPostToExistingChat": true,
                "existingChatIds": [id, "both"],
                "descriptionToPost": chosen,
            });
            rule(id, WorkspaceType::MicrosoftTeams, json)
        };
        let rules = [
            on_slack("without", existing("quiet, most, any", &without)),
            on_slack("short", existing("short, most, any", &short)),
            on_slack("full", existing("full, any", &json!({}))),
            // What is no choice asks for what a rule without one does.
            on_slack(
                "broken",
                existing("broken", &json!({ "descriptionToPost": 7 })),
            ),
            in_chat("a", "None"),
            in_chat("b", "FirstLines"),
        ];
        let channel = |id: &str, of: &[&str]| {
            let mut channel = WorkspaceRecordChannel::new(WorkspaceType::Slack, id, id);
            channel.notification_rule_ids = of.iter().map(ToString::to_string).collect();
            channel
        };
        let channels = [
            channel("C1", &["without"]),
            channel("C2", &["without", "short"]),
            channel("C3", &["deleted"]),
            // One that is kept twice is one channel.
            channel("C1", &["short"]),
        ];
        let read = |kind: Update| {
            let places = route(&rules, &channels, &message(&[kind]));
            let descriptions = places.iter().map(|place| place.description);
            said_in(&places)
                .into_iter()
                .zip(descriptions)
                .collect::<Vec<_>>()
        };
        let named = |places: &[(&str, DescriptionToPost)]| {
            places
                .iter()
                .map(|(name, description)| ((*name).to_string(), *description))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            read(Update::Created),
            named(&[
                ("C1", FirstLines),
                ("C2", FirstLines),
                ("C3", Full),
                ("#quiet", Nothing),
                ("#most", FirstLines),
                ("#any", Full),
                ("#short", FirstLines),
                ("#full", Full),
                ("#broken", Full),
                ("chat a", Nothing),
                ("chat both", FirstLines),
                ("chat b", FirstLines),
            ])
        );
        // A rule that does not want an update has no say in how it reads.
        let rules_that_edit = [
            on_slack("full", existing("ops", &json!({ "updatesToPost": [] }))),
            on_slack("short", existing("ops", &short)),
        ];
        let channels_of_both = [channel("C1", &["full", "short"])];
        let edit = message(&[Update::Edits]);
        for place in route(&rules_that_edit, &channels_of_both, &edit) {
            assert_eq!(place.description, FirstLines, "{place:?}");
        }
    }

    #[test]
    fn one_change_said_two_ways_reaches_each_channel_once() {
        let chose = |kinds: &[&str]| json!({ "updatesToPost": kinds });
        let rules = [
            rule(
                "now",
                WorkspaceType::Slack,
                existing("now", &chose(&["OnCallNow"])),
            ),
            rule(
                "next",
                WorkspaceType::Slack,
                existing("next", &chose(&["OnCallNext"])),
            ),
            rule(
                "both",
                WorkspaceType::Slack,
                existing("both", &chose(&["OnCallNow", "OnCallNext"])),
            ),
            rule(
                "mentions",
                WorkspaceType::Slack,
                existing("mentions", &json!({ "shouldMentionWhoIsOnCall": true })),
            ),
        ];
        let said = |change: &dyn Fn(&mut WorkspaceMessage)| {
            let mut message = message(&[Update::OnCallNow]);
            change(&mut message);
            said_in(&route(&rules, &[], &message))
        };
        assert_eq!(
            said(&|m| m.also_wanted_update_kinds = Some(vec![Update::OnCallNext])),
            ["#both", "#mentions"]
        );
        assert_eq!(
            said(&|m| m.not_wanted_update_kinds = Some(vec![Update::OnCallNext])),
            ["#now"]
        );
        assert_eq!(said(&|m| m.mentioning = Some(true)), ["#mentions"]);
        assert_eq!(said(&|m| m.mentioning = Some(false)), ["#now", "#both"]);
    }

    #[test]
    fn updates_are_threaded_only_where_every_rule_asks_for_it() {
        let threads = json!({
            "shouldPostUpdatesInThread": true,
            "shouldBroadcastKeyUpdatesInChannel": true,
        });
        let rules = [
            rule("a", WorkspaceType::Slack, existing("ops, shared", &threads)),
            rule("b", WorkspaceType::Slack, existing("shared", &json!({}))),
        ];
        let how = |places: &[Destination]| {
            places
                .iter()
                .map(|place| (place.in_thread, place.broadcasts))
                .collect::<Vec<_>>()
        };
        let places = route(&rules, &[], &message(&[Update::StateChanges]));
        assert_eq!(how(&places), [(true, false), (false, false)]);
        // A key update is also shown in the channel.
        let places = route(&rules, &[], &message(&[Update::ResolvedAndReopened]));
        assert_eq!(how(&places), [(true, true), (false, false)]);
        // The record's first message starts the thread.
        let mut first = message(&[Update::Created]);
        first.announces_record = true;
        assert_eq!(how(&route(&rules, &[], &first)), [(false, false); 2]);
    }
}
