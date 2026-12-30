//! What the lines of a test page's result say, as codes that the Dashboard words in its reader's
//! language (`OnCallTestPageLine.ts`), and where what a line tells of is put right.
//!
//! A line that no code stands for, a provider's own words, is shown as it is written.

use crate::escalation::{
    EMPTY_TEAM_LINE, NOBODY_NEXT_IN_ROTATION_LINE, NOBODY_ON_CALL_IN_SCHEDULE_LINE,
    NOT_A_PROJECT_MEMBER_LINE, POLICY_HAS_NO_ESCALATION_RULES_MESSAGE, RUN_NOBODY_NOTIFIED_MESSAGE,
    RUN_NOBODY_REACHED_MESSAGE, SENDING_NOTIFICATION_TO_USER_MESSAGE, TEST_PAGE_ANSWER_MINUTES,
    TEST_PAGE_ENDED_UNANSWERED_MESSAGE, TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE,
    TEST_PAGE_REACHED_NOBODY_MESSAGE, TEST_PAGE_RULES_RAN_MESSAGE,
    TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE,
};
use crate::live_notifications::test_page_facts::UNREADABLE_TEST_MESSAGE;
use crate::live_notifications::unusable::Why;
use crate::live_notifications::without_rule::{WentTo, WithoutRule};
use crate::live_notifications::DispatchChannel;
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::text::{
    read_away_until, read_empty_level_line, EmptyLevelLine, ALREADY_PAGED_TIMELINE_MESSAGE,
};
use chrono::{DateTime, Utc};
use serde::Serialize;

/// What a line says (`OnCallTestPageLine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all_fields = "camelCase")]
pub(super) enum LineCode {
    // A message's.
    MethodNotVerified {
        channel: OnCallPageChannel,
    },
    ChannelOff {
        channel: OnCallPageChannel,
    },
    PushDeviceNoLongerReceives {
        is_mobile_app: bool,
    },
    /// Without the amounts once nothing is left of the balance.
    ProjectBalanceTooLow {
        channel: OnCallPageChannel,
        #[serde(skip_serializing_if = "Option::is_none")]
        balance: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cost: Option<String>,
    },
    WorkspaceNotConnected {
        channel: OnCallPageChannel,
        is_project_connection: bool,
    },
    // A person's, or that of what the level names.
    OptedOut,
    NoRuleNoFallback,
    NoRuleFallsBack,
    NoVerifiedMethod(Named),
    ChannelsOffFallsBack {
        channels: Vec<OnCallPageChannel>,
    },
    ChannelsOffNoFallback {
        channels: Vec<OnCallPageChannel>,
    },
    ChannelsOffNothingToFallBackTo {
        channels: Vec<OnCallPageChannel>,
    },
    UnusableMethodsFallsBack {
        channels: Vec<OnCallPageChannel>,
    },
    UnusableMethodsNoFallback {
        channels: Vec<OnCallPageChannel>,
    },
    UnusableMethodsNothingToFallBackTo {
        channels: Vec<OnCallPageChannel>,
    },
    NotProjectMember(Named),
    AwayWithNobodyCovering {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        away_until: DateTime<Utc>,
    },
    TeamHasNoMembers(Named),
    NobodyNextInRotation(Named),
    NobodyOnCall(Named),
    LevelHasNoResponders,
    LevelPagedNobody,
    AlreadyPaged,
    SendingToPerson,
    RulesRan,
    RunUnreadable,
    // The run's.
    NobodyPaged,
    FirstLevelReachedNobody,
    EndedUnanswered {
        minutes: i64,
    },
    WentThroughEveryLevel,
    PolicyHasNoLevels,
}

/// Whom, or what, a line is about, while it has a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Named {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// The names of what a line of a run is about.
#[derive(Debug, Clone, Default)]
pub(super) struct LineNames {
    pub(super) user: Option<String>,
    pub(super) team: Option<String>,
    pub(super) schedule: Option<String>,
}

impl LineCode {
    /// What the line of a message says that was to go by `channel`.
    pub(super) fn of_message(line: &str, channel: OnCallPageChannel) -> Option<Self> {
        let line = line.trim();
        if let Some(why) = Why::read(line, DispatchChannel::from_page_channel(channel)) {
            let device_gone = |is_mobile_app| Self::PushDeviceNoLongerReceives { is_mobile_app };
            return match why {
                Why::PhoneGone => Some(device_gone(true)),
                Why::BrowserGone => Some(device_gone(false)),
                Why::NotVerified | Why::TurnedOff => Some(Self::MethodNotVerified { channel }),
                Why::Unreadable => None,
            };
        }
        if line.contains(" off in this project.") {
            return Some(Self::ChannelOff { channel });
        }
        if let Some(rest) = line.strip_prefix("This project's balance ") {
            let amounts: Vec<String> = rest
                .split('(')
                .skip(1)
                .filter_map(|part| Some(part.split_once(')')?.0.to_string()))
                .collect();
            let (balance, cost) = match amounts.as_slice() {
                [balance, cost, ..] => (Some(balance.clone()), Some(cost.clone())),
                _ => (None, None),
            };
            return Some(Self::ProjectBalanceTooLow {
                channel,
                balance,
                cost,
            });
        }
        let is_project_connection = line.starts_with("This project is not connected to ");
        (is_project_connection || line.starts_with("This account is not connected to ")).then_some(
            Self::WorkspaceNotConnected {
                channel,
                is_project_connection,
            },
        )
    }

    /// What a line of the run's timeline says.
    pub(super) fn of_step(line: &str, names: LineNames) -> Option<Self> {
        let line = line.trim();
        let person = |name| Named { name };
        match line {
            NOT_A_PROJECT_MEMBER_LINE => return Some(Self::NotProjectMember(person(names.user))),
            EMPTY_TEAM_LINE => return Some(Self::TeamHasNoMembers(person(names.team))),
            NOBODY_NEXT_IN_ROTATION_LINE => {
                return Some(Self::NobodyNextInRotation(person(names.schedule)));
            }
            NOBODY_ON_CALL_IN_SCHEDULE_LINE => {
                return Some(Self::NobodyOnCall(person(names.schedule)));
            }
            ALREADY_PAGED_TIMELINE_MESSAGE => return Some(Self::AlreadyPaged),
            SENDING_NOTIFICATION_TO_USER_MESSAGE => return Some(Self::SendingToPerson),
            TEST_PAGE_RULES_RAN_MESSAGE => return Some(Self::RulesRan),
            UNREADABLE_TEST_MESSAGE => return Some(Self::RunUnreadable),
            _ => {}
        }
        match read_empty_level_line(Some(line)) {
            Some(EmptyLevelLine::NoResponders) => return Some(Self::LevelHasNoResponders),
            Some(EmptyLevelLine::PagedNobody) => return Some(Self::LevelPagedNobody),
            Some(EmptyLevelLine::Legacy) | None => {}
        }
        if let Some(away_until) = read_away_until(Some(line)) {
            return Some(Self::AwayWithNobodyCovering {
                name: names.user,
                away_until,
            });
        }
        Some(match WithoutRule::read(line)? {
            WithoutRule::OptedOut => Self::OptedOut,
            WithoutRule::NoRule(WentTo::TheirMethods) => Self::NoRuleFallsBack,
            WithoutRule::NoRule(WentTo::NowhereAsSwitchedOff) => Self::NoRuleNoFallback,
            WithoutRule::NoRule(WentTo::NowhereAsNoMethod) => {
                Self::NoVerifiedMethod(person(names.user))
            }
            WithoutRule::ChannelsOff(channels, WentTo::TheirMethods) => {
                Self::ChannelsOffFallsBack { channels }
            }
            WithoutRule::ChannelsOff(channels, WentTo::NowhereAsSwitchedOff) => {
                Self::ChannelsOffNoFallback { channels }
            }
            WithoutRule::ChannelsOff(channels, WentTo::NowhereAsNoMethod) => {
                Self::ChannelsOffNothingToFallBackTo { channels }
            }
            WithoutRule::UnusableMethods(channels, WentTo::TheirMethods) => {
                Self::UnusableMethodsFallsBack { channels }
            }
            WithoutRule::UnusableMethods(channels, WentTo::NowhereAsSwitchedOff) => {
                Self::UnusableMethodsNoFallback { channels }
            }
            WithoutRule::UnusableMethods(channels, WentTo::NowhereAsNoMethod) => {
                Self::UnusableMethodsNothingToFallBackTo { channels }
            }
        })
    }

    /// What the run says of itself.
    pub(super) fn of_run(line: &str) -> Option<Self> {
        match line.trim() {
            TEST_PAGE_REACHED_NOBODY_MESSAGE
            | RUN_NOBODY_NOTIFIED_MESSAGE
            | RUN_NOBODY_REACHED_MESSAGE => Some(Self::NobodyPaged),
            TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE => Some(Self::FirstLevelReachedNobody),
            TEST_PAGE_ENDED_UNANSWERED_MESSAGE => Some(Self::EndedUnanswered {
                minutes: TEST_PAGE_ANSWER_MINUTES,
            }),
            TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE => Some(Self::WentThroughEveryLevel),
            POLICY_HAS_NO_ESCALATION_RULES_MESSAGE => Some(Self::PolicyHasNoLevels),
            _ => None,
        }
    }
}

/// Where the reason that a message did not go out is put right (`OnCallTestPageFix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum Fix {
    ProjectBalance,
    ProjectNotificationSettings,
    ProjectCallAndSms,
    ProjectWorkspaceConnections,
    OnCallRules,
    NotificationMethods,
}

/// The words of a reason that tell where, the first that fits.
const FIXES: [(&[&str], Fix); 6] = [
    (&["balance"], Fix::ProjectBalance),
    (
        &["is off in this project", "are off in this project"],
        Fix::ProjectNotificationSettings,
    ),
    (&["twilio"], Fix::ProjectCallAndSms),
    (
        &[
            "not connected to slack",
            "not connected to microsoft teams",
            "not connected to mattermost",
            "workspace",
        ],
        Fix::ProjectWorkspaceConnections,
    ),
    (
        &["belongs to a different user", "no notification rule"],
        Fix::OnCallRules,
    ),
    (
        &[
            "not verified",
            "no longer receives",
            "register it again",
            "no verified notification method",
            "open the app",
        ],
        Fix::NotificationMethods,
    ),
];

impl Fix {
    pub(super) fn of(reason: &str) -> Option<Self> {
        let reason = reason.to_lowercase();
        FIXES
            .iter()
            .find(|(words, _)| words.iter().any(|word| reason.contains(word)))
            .map(|(_, fix)| *fix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::{LEVEL_HAS_NO_RESPONDERS_MESSAGE, LEVEL_PAGED_NOBODY_MESSAGE};
    use crate::live_notifications::without_rule::lines_without_rule;
    use serde_json::{json, Value};
    use OnCallPageChannel::{Email, Mattermost, Push, Sms};

    #[test]
    fn a_message_that_did_not_go_out_says_why_as_a_code_and_where_to_fix_it() {
        for (channel, line, code, fix) in [
            (
                Sms,
                "SMS not sent because phone +1 555 010 0100 is not verified.",
                json!({ "code": "MethodNotVerified", "channel": "SMS" }),
                Some(Fix::NotificationMethods),
            ),
            (
                OnCallPageChannel::CustomChannel,
                "Not sent: Radio is turned off.",
                json!({ "code": "MethodNotVerified", "channel": "Custom Channel" }),
                None,
            ),
            (
                Push,
                "Push notification not sent: this device no longer receives push notifications. Open the mobile app on it to register it again.",
                json!({ "code": "PushDeviceNoLongerReceives", "isMobileApp": true }),
                Some(Fix::NotificationMethods),
            ),
            (
                Email,
                "Email is off in this project. An admin can turn it on in Project Settings.",
                json!({ "code": "ChannelOff", "channel": "Email" }),
                Some(Fix::ProjectNotificationSettings),
            ),
            (
                Sms,
                "This project's balance is used up.",
                json!({ "code": "ProjectBalanceTooLow", "channel": "SMS" }),
                Some(Fix::ProjectBalance),
            ),
            (
                Sms,
                "This project's balance (0.05\u{a0}USD) is less than this SMS costs (0.10\u{a0}USD).",
                json!({
                    "code": "ProjectBalanceTooLow", "channel": "SMS",
                    "balance": "0.05\u{a0}USD", "cost": "0.10\u{a0}USD",
                }),
                Some(Fix::ProjectBalance),
            ),
            (
                Mattermost,
                "This project is not connected to Mattermost. Please go to Project Settings and connect the account.",
                json!({
                    "code": "WorkspaceNotConnected", "channel": "Mattermost",
                    "isProjectConnection": true,
                }),
                Some(Fix::ProjectWorkspaceConnections),
            ),
            (Email, "The mailbox is full.", Value::Null, None),
        ] {
            assert_eq!(json!(LineCode::of_message(line, channel)), code, "{line}");
            assert_eq!(Fix::of(line), fix, "{line}");
        }
    }

    #[test]
    fn a_line_of_the_run_says_as_a_code_whom_it_did_not_page_and_why() {
        let names = || LineNames {
            user: Some("Ada".to_string()),
            team: Some("SRE".to_string()),
            schedule: Some("Nights".to_string()),
        };
        for (line, code) in [
            (NOT_A_PROJECT_MEMBER_LINE, json!({ "code": "NotProjectMember", "name": "Ada" })),
            (EMPTY_TEAM_LINE, json!({ "code": "TeamHasNoMembers", "name": "SRE" })),
            (NOBODY_NEXT_IN_ROTATION_LINE, json!({ "code": "NobodyNextInRotation", "name": "Nights" })),
            (NOBODY_ON_CALL_IN_SCHEDULE_LINE, json!({ "code": "NobodyOnCall", "name": "Nights" })),
            (LEVEL_HAS_NO_RESPONDERS_MESSAGE, json!({ "code": "LevelHasNoResponders" })),
            (LEVEL_PAGED_NOBODY_MESSAGE, json!({ "code": "LevelPagedNobody" })),
            (ALREADY_PAGED_TIMELINE_MESSAGE, json!({ "code": "AlreadyPaged" })),
            (SENDING_NOTIFICATION_TO_USER_MESSAGE, json!({ "code": "SendingToPerson" })),
            (TEST_PAGE_RULES_RAN_MESSAGE, json!({ "code": "RulesRan" })),
            (UNREADABLE_TEST_MESSAGE, json!({ "code": "RunUnreadable" })),
            (
                "Skipped because this user is away until 2026-10-17 09:00 UTC, and nobody is named to cover for them.",
                json!({ "code": "AwayWithNobodyCovering", "name": "Ada", "awayUntil": "2026-10-17T09:00:00Z" }),
            ),
            ("The page to this person could not go out.", Value::Null),
        ] {
            assert_eq!(json!(LineCode::of_step(line, names())), code, "{line}");
        }
        let (opted_out, without_rule) = lines_without_rule();
        let codes: Vec<Value> = std::iter::once(&opted_out)
            .chain(&without_rule)
            .map(|line| json!(LineCode::of_step(line, names())))
            .collect();
        let person = json!({ "code": "NoVerifiedMethod", "name": "Ada" });
        let of = |code: &str, channels: &[&str]| json!({ "code": code, "channels": channels });
        let nothing_to_fall_back_to = "UnusableMethodsNothingToFallBackTo";
        assert_eq!(
            codes,
            [
                json!({ "code": "OptedOut" }),
                json!({ "code": "NoRuleFallsBack" }),
                json!({ "code": "NoRuleNoFallback" }),
                person.clone(),
                person,
                of("ChannelsOffFallsBack", &["SMS", "Push"]),
                of("ChannelsOffNoFallback", &["SMS", "Push"]),
                of("ChannelsOffNothingToFallBackTo", &["SMS", "Push"]),
                of("ChannelsOffNothingToFallBackTo", &["SMS", "Push"]),
                of("UnusableMethodsFallsBack", &["Push", "SMS"]),
                of("UnusableMethodsNoFallback", &["Push", "SMS"]),
                of(nothing_to_fall_back_to, &["Push", "SMS"]),
                of(nothing_to_fall_back_to, &["Push", "SMS"]),
                of("UnusableMethodsFallsBack", &["Custom Channel"]),
                of("UnusableMethodsNoFallback", &["Custom Channel"]),
                of(nothing_to_fall_back_to, &["Custom Channel"]),
                of(nothing_to_fall_back_to, &["Custom Channel"]),
            ]
        );
        let nameless = LineCode::of_step(NOT_A_PROJECT_MEMBER_LINE, LineNames::default());
        assert_eq!(json!(nameless), json!({ "code": "NotProjectMember" }));
    }

    #[test]
    fn a_run_says_as_a_code_how_it_ended() {
        for (line, code) in [
            (
                TEST_PAGE_REACHED_NOBODY_MESSAGE,
                json!({ "code": "NobodyPaged" }),
            ),
            (
                RUN_NOBODY_NOTIFIED_MESSAGE,
                json!({ "code": "NobodyPaged" }),
            ),
            (RUN_NOBODY_REACHED_MESSAGE, json!({ "code": "NobodyPaged" })),
            (
                TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE,
                json!({ "code": "FirstLevelReachedNobody" }),
            ),
            (
                TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
                json!({ "code": "EndedUnanswered", "minutes": 15 }),
            ),
            (
                TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE,
                json!({ "code": "WentThroughEveryLevel" }),
            ),
            (
                POLICY_HAS_NO_ESCALATION_RULES_MESSAGE,
                json!({ "code": "PolicyHasNoLevels" }),
            ),
            ("Acknowledged by Ada.", Value::Null),
        ] {
            assert_eq!(json!(LineCode::of_run(line)), code, "{line}");
        }
    }
}
