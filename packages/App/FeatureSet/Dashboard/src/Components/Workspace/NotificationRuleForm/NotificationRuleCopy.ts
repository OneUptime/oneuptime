import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import {
  canChooseDescription,
  getDescriptionToPost,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleDescription";
import NotificationRuleInvites, {
  NotificationRuleInvitee,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleInvites";
import IncidentNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import WorkspaceChannelTopicSetting, {
  WorkspaceChannelTopicEventType,
} from "Common/Utils/Workspace/WorkspaceChannelTopicSetting";
import {
  MattermostConnectionTeam,
  SlackOrganizationWorkspace,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import {
  composedValue,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { RuleCriteriaSubject } from "Common/Types/Rules/RuleCriteriaSubject";
import {
  getRuleCriteriaSubjectCopy,
  RuleCriteriaSubjectCopy,
} from "Common/UI/Components/RuleCriteria/RuleCriteriaSubjectCopy";
import { formatNameList } from "../../AiAccess/AiAccessModes";
import {
  canRuleCreateChannel,
  ChannelRecordEventType,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleOwnChannel";
import { DESCRIPTION_TO_POST_COPY } from "./NotificationRuleDescriptionCopy";

/*
 * WHAT A WORKSPACE NOTIFICATION RULE SAYS, IN PLAIN WORDS.
 *
 * The rule form's words and the sentences that say what a rule does, on
 * its card and under its form as it is filled in:
 *
 *   When: Incident State contains any Acknowledged
 *   Then:
 *     - Creates a channel like #inc-42 for each incident.
 *     - Invites on-call responders as they are paged, the Incident
 *       Commander and other incident roles as they are assigned and owners
 *       as they are added.
 *     - Archives the channel when the incident is resolved.
 *     - Posts updates in #ops.
 *
 * A security case rule, a hunt rule and an SLO rule only post to channels
 * and chats people have (NotificationRuleOwnChannel), so the words about a
 * channel of the record's own exist only for the kinds of record that can
 * have one.
 *
 * React-free, so the copy can be read where React is not (App's tests).
 * Every sentence is whole in the locale files - one per kind of record
 * where the record is named - so it reads right in every language; a list
 * of names goes in as a composedValue built in the sentence's language.
 */

type ByEventType = Readonly<Record<NotificationRuleEventType, string>>;

// Words about the channel a rule creates: only where a rule can create one.
type ByChannelEventType = Readonly<Record<ChannelRecordEventType, string>>;

// The Conditions step's field: which records the rule is for.
export const NOTIFICATION_RULE_CONDITIONS_TITLES: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey("Which incidents"),
  [NotificationRuleEventType.Alert]: translationKey("Which alerts"),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Which incident episodes",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Which alert episodes",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Which maintenance events",
  ),
  [NotificationRuleEventType.Monitor]: translationKey("Which monitors"),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Which on-call policies",
  ),
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Which security cases",
  ),
  [NotificationRuleEventType.SecurityHunt]: translationKey("Which hunts"),
  [NotificationRuleEventType.ServiceLevelObjective]:
    translationKey("Which SLOs"),
};

/*
 * And when they are checked: when the record is created and each time it
 * changes - so a rule for acknowledged incidents acts when an incident is
 * acknowledged, not only when one is created. A security case's rules are
 * checked each time there is something to post about the case
 * (SecurityCaseNotifications), against the case as it is then.
 */
export const NOTIFICATION_RULE_CONDITIONS_DESCRIPTIONS: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Conditions are checked when an incident is created and again each time it changes, so a rule for acknowledged incidents acts when an incident is acknowledged.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Conditions are checked when an alert is created and again each time it changes, so a rule for acknowledged alerts acts when an alert is acknowledged.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Conditions are checked when an incident episode is created and again each time it changes.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Conditions are checked when an alert episode is created and again each time it changes.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Conditions are checked when an event is created and again each time it changes, so a rule for ongoing events acts when an event starts.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Conditions are checked when a monitor is created and again each time it changes.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Conditions are checked when an on-call policy is created and again each time it changes.",
  ),
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Conditions are checked each time there is something to post about a security case: when it opens or rises to a higher priority, is assigned, has a playbook step waiting for approval, or is about to miss a response target.",
  ),
  // What there is to post about a hunt: SecurityHuntNotifications.
  [NotificationRuleEventType.SecurityHunt]: translationKey(
    "Conditions are checked each time a scheduled run of a hunt finds security events.",
  ),
  /*
   * What there is to post about an SLO: SloWorkspaceNotifications. Status
   * changes only for a rule that picks them (SloRuleChanges, #6596).
   */
  [NotificationRuleEventType.ServiceLevelObjective]: translationKey(
    "Conditions are checked each time an SLO's error budget policy changes, and, for a rule with an SLO Status Change condition, each time its status changes.",
  ),
};

/*
 * What the Conditions step asks first, under "Which incidents": every
 * record of the rule's kind, or only those its conditions match - "All
 * incidents" / "Only incidents that match conditions", the words every
 * other rule's conditions are asked with (RuleCriteriaSubjectCopy). A new
 * rule starts on the first. It said "No conditions: the rule is for every
 * incident." under an Add Condition button, and people added a condition
 * they did not want.
 */
const RULE_SUBJECTS: Readonly<
  Partial<Record<NotificationRuleEventType, RuleCriteriaSubject>>
> = {
  [NotificationRuleEventType.Incident]: RuleCriteriaSubject.Incidents,
  [NotificationRuleEventType.Alert]: RuleCriteriaSubject.Alerts,
  [NotificationRuleEventType.IncidentEpisode]:
    RuleCriteriaSubject.IncidentEpisodes,
  [NotificationRuleEventType.AlertEpisode]: RuleCriteriaSubject.AlertEpisodes,
  [NotificationRuleEventType.ScheduledMaintenance]:
    RuleCriteriaSubject.ScheduledMaintenanceEvents,
  [NotificationRuleEventType.Monitor]: RuleCriteriaSubject.Monitors,
  [NotificationRuleEventType.OnCallDutyPolicy]:
    RuleCriteriaSubject.OnCallPolicies,
  [NotificationRuleEventType.ServiceLevelObjective]:
    RuleCriteriaSubject.ServiceLevelObjectives,
};

/*
 * The kinds of record only these rules are about, so no other rule's
 * conditions name them (RuleCriteriaSubject has no security cases): their
 * two answers, in the same words.
 */
const OWN_ANSWERS: Readonly<
  Partial<Record<NotificationRuleEventType, RuleCriteriaSubjectCopy>>
> = {
  [NotificationRuleEventType.SecurityCase]: {
    all: translationKey("All security cases"),
    matching: translationKey("Only security cases that match conditions"),
  },
  [NotificationRuleEventType.SecurityHunt]: {
    all: translationKey("All hunts"),
    matching: translationKey("Only hunts that match conditions"),
  },
};

const answersByEventType: (
  pick: (copy: RuleCriteriaSubjectCopy) => string,
) => ByEventType = (
  pick: (copy: RuleCriteriaSubjectCopy) => string,
): ByEventType => {
  const answers: Partial<Record<NotificationRuleEventType, string>> = {};

  for (const eventType of Object.values(NotificationRuleEventType)) {
    answers[eventType] = pick(
      OWN_ANSWERS[eventType] ||
        getRuleCriteriaSubjectCopy(RULE_SUBJECTS[eventType]),
    );
  }

  return answers as Record<NotificationRuleEventType, string>;
};

// "All incidents": a new rule's answer, with no conditions.
export const APPLIES_TO_ALL_ANSWERS: ByEventType = answersByEventType(
  (copy: RuleCriteriaSubjectCopy): string => {
    return copy.all;
  },
);

// "Only incidents that match conditions": the answer that opens them.
export const APPLIES_TO_MATCHING_ANSWERS: ByEventType = answersByEventType(
  (copy: RuleCriteriaSubjectCopy): string => {
    return copy.matching;
  },
);

/*
 * What one rule of each kind is called - on the card's Create button, the
 * rule form's title, the list's count and its empty state - whole, so each
 * reads in the reader's language. They were made from the kind's name,
 * "Incident" + " Notification Rule", which no locale had: German read
 * "Neu erstellen: Incident Notification Rule".
 */
export const RULE_SINGULAR_NAMES: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Incident Notification Rule",
  ),
  [NotificationRuleEventType.Alert]: translationKey("Alert Notification Rule"),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Incident Episode Notification Rule",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Alert Episode Notification Rule",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Scheduled Maintenance Notification Rule",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Monitor Notification Rule",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "On-Call Policy Notification Rule",
  ),
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Security Case Notification Rule",
  ),
  [NotificationRuleEventType.SecurityHunt]: translationKey(
    "Hunt Notification Rule",
  ),
  [NotificationRuleEventType.ServiceLevelObjective]: translationKey(
    "SLO Notification Rule",
  ),
};

export const RULE_PLURAL_NAMES: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Incident Notification Rules",
  ),
  [NotificationRuleEventType.Alert]: translationKey("Alert Notification Rules"),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Incident Episode Notification Rules",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Alert Episode Notification Rules",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Scheduled Maintenance Notification Rules",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Monitor Notification Rules",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "On-Call Policy Notification Rules",
  ),
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Security Case Notification Rules",
  ),
  [NotificationRuleEventType.SecurityHunt]: translationKey(
    "Hunt Notification Rules",
  ),
  [NotificationRuleEventType.ServiceLevelObjective]: translationKey(
    "SLO Notification Rules",
  ),
};

/*
 * What a rule's conditions check, and how: the Conditions step's dropdowns
 * and the rule's card show a condition's field by its own value
 * (NotificationRuleConditionCheckOn - "Incident State"), and these are its
 * words, listed so each is translated: a German reader read "Vorfallsstatus
 * Contains Any". How a condition compares is said in the words of a
 * sentence ("is any of": NotificationRuleConditionWords); an operator with
 * none of its own is said by its stored value (ConditionType), whose words
 * are listed below it. A test holds the lists to the enums. They are not
 * imported here, which keeps this module free of the condition module and
 * the UI it reaches. A field whose stored value has words of its own
 * (CHECK_ON_LABELS: "On Call Duty Policy Name" is shown as "On-Call Policy
 * Name") is listed by those words.
 */
export const CONDITION_FIELD_WORDS: ReadonlyArray<string> = [
  translationKey("Monitor Name"),
  translationKey("Incident Title"),
  translationKey("Incident Description"),
  translationKey("Incident Severity"),
  translationKey("Incident State"),
  translationKey("Monitor Type"),
  translationKey("Monitor Status"),
  translationKey("Alert Title"),
  translationKey("Alert Description"),
  translationKey("Alert Severity"),
  translationKey("Alert State"),
  translationKey("Alert Episode Title"),
  translationKey("Alert Episode Description"),
  translationKey("Alert Episode Severity"),
  translationKey("Alert Episode State"),
  translationKey("Alert Episode Labels"),
  translationKey("Incident Episode Title"),
  translationKey("Incident Episode Description"),
  translationKey("Incident Episode Severity"),
  translationKey("Incident Episode State"),
  translationKey("Incident Episode Labels"),
  translationKey("Scheduled Maintenance Title"),
  translationKey("Scheduled Maintenance Description"),
  translationKey("Scheduled Maintenance State"),
  translationKey("Incident Labels"),
  translationKey("Alert Labels"),
  translationKey("Monitor Labels"),
  translationKey("Scheduled Maintenance Labels"),
  translationKey("Monitors"),
  translationKey("On-Call Policy Name"),
  translationKey("On-Call Policy Description"),
  translationKey("On-Call Policy Labels"),
  translationKey("On-Call Policy"),
  translationKey("Security Case Title"),
  translationKey("Security Case Description"),
  translationKey("Security Case Priority"),
  translationKey("Security Case Status"),
  translationKey("Security Case Source"),
  translationKey("Security Case Labels"),
  translationKey("Security Hunt Name"),
  translationKey("SLO Name"),
  translationKey("SLOs"),
  translationKey("SLO Labels"),
  translationKey("Error Budget Policy Change"),
  translationKey("SLO Status Change"),
  translationKey("Incident Owner"),
  translationKey("Alert Owner"),
  translationKey("Incident Episode Owner"),
  translationKey("Alert Episode Owner"),
  translationKey("Scheduled Maintenance Owner"),
  translationKey("Monitor Owner"),
  translationKey("On-Call Policy Owner"),
  translationKey("SLO Owner"),
];

/*
 * What an SLO rule's Error Budget Policy Change condition offers, and the
 * card shows (SloErrorBudgetPolicyChange): what moved in the SLO's error
 * budget policy, listed here so each is translated. A test holds the list
 * to the enum.
 */
export const ERROR_BUDGET_POLICY_CHANGE_WORDS: ReadonlyArray<string> = [
  translationKey("Entered a more severe tier"),
  translationKey("Recovered to a less severe tier"),
  translationKey("Left every tier"),
  translationKey("Deployments frozen"),
  translationKey("Deployments allowed again"),
];

/*
 * And what its SLO Status Change condition offers (SloStatusChange, #6596):
 * how the SLO's status changed. A test holds the list to the enum.
 */
export const SLO_STATUS_CHANGE_WORDS: ReadonlyArray<string> = [
  translationKey("Became At Risk"),
  translationKey("Budget exhausted"),
  translationKey("Healthy again"),
];

export const CONDITION_OPERATOR_WORDS: ReadonlyArray<string> = [
  translationKey("Equal To"),
  translationKey("Not Equal To"),
  translationKey("Greater Than"),
  translationKey("Less Than"),
  translationKey("Greater Than Or Equal To"),
  translationKey("Less Than Or Equal To"),
  translationKey("Contains"),
  translationKey("Contains Any"),
  translationKey("Not Contains"),
  translationKey("Starts With"),
  translationKey("Ends With"),
  translationKey("Is Empty"),
  translationKey("Is Not Empty"),
  translationKey("True"),
  translationKey("False"),
  translationKey("Contains All"),
];

// The rules' card on a product's Slack or Microsoft Teams page.
export const NOTIFICATION_RULES_CARD_TITLE: string =
  translationKey("Notification Rules");

/*
 * The card's title on a page with more than one kind of rule, each card
 * under the other: Security Events' Slack and Microsoft Teams pages hold
 * the rules that post security cases and the rules that post what hunts
 * find. Every other kind of rule is the only one on its page, and its card
 * is "Notification Rules".
 */
export const NOTIFICATION_RULES_CARD_TITLES: Readonly<
  Partial<Record<NotificationRuleEventType, string>>
> = {
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Security Case Rules",
  ),
  [NotificationRuleEventType.SecurityHunt]: translationKey("Hunt Rules"),
};

export function getNotificationRulesCardTitle(
  eventType: NotificationRuleEventType,
): string {
  return (
    NOTIFICATION_RULES_CARD_TITLES[eventType] || NOTIFICATION_RULES_CARD_TITLE
  );
}

export const NOTIFICATION_RULES_CARD_DESCRIPTIONS: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Each rule picks the incidents it is for, then posts their updates to channels you have, or creates a channel for each incident with the people working on it.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Each rule picks the alerts it is for, then posts their updates to channels you have, or creates a channel for each alert with the people working on it.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Each rule picks the incident episodes it is for, then posts their updates to channels you have, or creates a channel for each episode with the people working on it.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Each rule picks the alert episodes it is for, then posts their updates to channels you have, or creates a channel for each episode with the people working on it.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Each rule picks the maintenance events it is for, then posts their updates to channels you have, or creates a channel for each event.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Each rule picks the monitors it is for, then posts their updates to channels you have, or creates a channel for each monitor.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Each rule picks the on-call policies it is for, then posts their updates to channels you have, or creates a channel for each policy.",
  ),
  // What there is to post about a case: SecurityCaseNotifications.
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Each rule picks the security cases it is for and the notices it posts to channels you have: new and raised cases, assignments, approvals needed and response targets.",
  ),
  // What there is to post about a hunt: SecurityHuntNotifications.
  [NotificationRuleEventType.SecurityHunt]: translationKey(
    "Each rule picks the hunts it is for, then posts to channels you have each time a scheduled run finds security events.",
  ),
  // What there is to post about an SLO: SloWorkspaceNotifications.
  [NotificationRuleEventType.ServiceLevelObjective]: translationKey(
    "Each rule picks the SLOs it is for, then posts to channels you have when an SLO's error budget policy changes, and, if the rule picks them, when its status changes.",
  ),
};

// The Destination step's field.
export const NOTIFICATION_RULE_DESTINATION_TITLES: Readonly<
  Record<WorkspaceType, string>
> = {
  [WorkspaceType.Slack]: translationKey("Then, in Slack"),
  [WorkspaceType.MicrosoftTeams]: translationKey("Then, in Microsoft Teams"),
  [WorkspaceType.Mattermost]: translationKey("Then, in Mattermost"),
  [WorkspaceType.Matrix]: translationKey("Then, in Matrix"),
};

export const NOTIFICATION_RULE_DESTINATION_DESCRIPTION: string = translationKey(
  "Where updates are posted, and who joins the channel the rule creates.",
);

/*
 * A rule that only posts (a security case's) creates no channel, so nobody
 * joins one: the step is only where it posts.
 */
export const POSTS_ONLY_DESTINATION_DESCRIPTIONS: Readonly<
  Record<WorkspaceType, string>
> = {
  [WorkspaceType.Slack]: translationKey("The channels the rule posts in."),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "The channels and chats the rule posts in.",
  ),
  [WorkspaceType.Mattermost]: translationKey("The channels the rule posts in."),
  [WorkspaceType.Matrix]: translationKey("The rooms the rule posts in."),
};

export function getNotificationRuleDestinationDescription(data: {
  eventType: NotificationRuleEventType;
  workspaceType: WorkspaceType;
}): string {
  return canRuleCreateChannel(data.eventType)
    ? NOTIFICATION_RULE_DESTINATION_DESCRIPTION
    : POSTS_ONLY_DESTINATION_DESCRIPTIONS[data.workspaceType];
}

// The switch that creates a channel for each record.
export const CREATE_CHANNEL_TITLES: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Create a channel for each incident",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Create a channel for each alert",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Create a channel for each incident episode",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Create a channel for each alert episode",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Create a channel for each maintenance event",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Create a channel for each monitor",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Create a channel for each on-call policy",
  ),
};

export const CREATE_CHANNEL_DESCRIPTIONS: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "The first time an incident matches this rule, OneUptime creates its channel and posts the incident's updates there.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "The first time an alert matches this rule, OneUptime creates its channel and posts the alert's updates there.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "The first time an incident episode matches this rule, OneUptime creates its channel and posts the episode's updates there.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "The first time an alert episode matches this rule, OneUptime creates its channel and posts the episode's updates there.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "The first time a maintenance event matches this rule, OneUptime creates its channel and posts the event's updates there.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "The first time a monitor matches this rule, OneUptime creates its channel and posts the monitor's updates there.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "The first time an on-call policy matches this rule, OneUptime creates its channel and posts the policy's updates there.",
  ),
};

// Who joins the channel: the people the record has, as they join it.
export const WHO_JOINS_SECTION_TITLE: string = translationKey(
  "Who joins the channel",
);

/*
 * Under it, what the rule's workspace does, in its own words. One sentence
 * used to say "a connected Slack account" on Mattermost and Matrix rules
 * too, and was wrong even for Slack (#13801):
 * - Slack and Mattermost find somebody by the account they connected, or
 *   else by their email address (findWorkspaceUserIdsToInvite), and name
 *   whoever they find neither way in a note in the channel
 *   (ChannelMembersNotAddedNotice).
 * - Matrix invites, and only the accounts people connected: it finds
 *   nobody by email address, and its rooms get no such note.
 * - Microsoft Teams adds nobody: a team's channels are open to all of its
 *   members.
 */
export const WHO_JOINS_SECTION_DESCRIPTIONS: Readonly<
  Record<WorkspaceType, string>
> = {
  [WorkspaceType.Slack]: translationKey(
    "People are added as they join, not only when the channel is created. Someone OneUptime cannot find in Slack, by their connected account or their email address, is named in the channel instead.",
  ),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "Everyone in the team can open the channel: Microsoft Teams shows a team's channels to all of its members.",
  ),
  [WorkspaceType.Mattermost]: translationKey(
    "People are added as they join, not only when the channel is created. Someone OneUptime cannot find in Mattermost, by their connected account or their email address, is named in the channel instead.",
  ),
  [WorkspaceType.Matrix]: translationKey(
    "People are invited as they join, not only when the channel is created. Someone who has not connected their Matrix account in User Settings is not invited.",
  ),
};

export const ON_CALL_RESPONDERS_TITLE: string = translationKey(
  "On-call responders, as they are paged",
);

/*
 * People paged as observers (OnCallObserverPage) are kept informed, not
 * pulled into the response: this does not add them. Naming their team on
 * the rule does.
 */
export const ON_CALL_RESPONDERS_DESCRIPTION: string = translationKey(
  "Everyone paged by an on-call policy to respond. People paged as observers are not added.",
);

export const INCIDENT_ROLES_TITLE: string = translationKey(
  "Incident Commander and other incident roles, as they are assigned",
);

export const INCIDENT_ROLES_DESCRIPTION: string = translationKey(
  "The commander is usually assigned when someone first acknowledges the incident or changes its state.",
);

export const OWNERS_TITLE: string = translationKey("Owners, as they are added");

export const ALSO_INVITE_TITLE: string = translationKey("Also invite");

export const ALSO_INVITE_DESCRIPTION: string = translationKey(
  "These people and teams join every channel the rule creates, with whoever is on call in these schedules when the channel is created. Nobody is paged.",
);

export const ALSO_INVITE_BUTTON_TEXT: string = translationKey(
  "Add people, teams or schedules",
);

export const ALSO_INVITE_SEARCH_PLACEHOLDER: string = translationKey(
  "Search people, teams or schedules...",
);

export const ALSO_INVITE_EMPTY_TEXT: string = translationKey(
  "No people, teams or schedules available.",
);

/*
 * Microsoft Teams adds nobody to a channel: the people on call in the
 * schedules a rule names are @mentioned in it instead, so Teams notifies
 * them (MicrosoftTeamsOnCallMention).
 */
export const MENTION_ON_CALL_TITLE: string = translationKey(
  "Mention who is on call",
);

export const MENTION_ON_CALL_DESCRIPTION: string = translationKey(
  "Whoever is on call in these schedules when the channel is created is @mentioned in it, so Microsoft Teams notifies them. Nobody is paged.",
);

export const MENTION_ON_CALL_BUTTON_TEXT: string =
  translationKey("Add schedules");

export const MENTION_ON_CALL_SEARCH_PLACEHOLDER: string = translationKey(
  "Search on-call schedules...",
);

export const MENTION_ON_CALL_EMPTY_TEXT: string = translationKey(
  "No on-call schedules available.",
);

// What happens to the channel when the record is over.
export const ARCHIVE_CHANNEL_TITLES: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Archive the channel when the incident is resolved",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Archive the channel when the alert is resolved",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Archive the channel when the incident episode is resolved",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Archive the channel when the alert episode is resolved",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Archive the channel when the event is completed",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Archive the channel when the monitor is deleted",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Archive the channel when the on-call policy is deleted",
  ),
};

/*
 * The channel's topic, which says where the record stands and changes as
 * it does (WorkspaceChannelTopic, #13788): a Mattermost channel calls it
 * its header. Offered where the channel shows one
 * (WorkspaceChannelTopicSetting): never for Microsoft Teams.
 */
export const KEEP_TOPIC_TITLES: Readonly<Record<WorkspaceType, string>> = {
  [WorkspaceType.Slack]: translationKey("Keep the channel topic up to date"),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "Keep the channel topic up to date",
  ),
  [WorkspaceType.Mattermost]: translationKey(
    "Keep the channel header up to date",
  ),
  [WorkspaceType.Matrix]: translationKey("Keep the channel topic up to date"),
};

// What the switch does, on: what the topic shows.
export const KEEP_TOPIC_DESCRIPTIONS: Readonly<
  Record<WorkspaceChannelTopicEventType, string>
> = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Shows the incident's severity, state, Incident Commander and title, and changes when they do.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Shows the episode's severity, state, Incident Commander and title, and changes when they do.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Shows the alert's severity, state and title, and changes when they do.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Shows the episode's severity, state and title, and changes when they do.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Shows the event's state and title, and changes when they do.",
  ),
};

// Posting to channels and chats people already have.
export const POST_TO_EXISTING_CHANNELS_TITLE: string = translationKey(
  "Post to existing channels",
);

export const POST_TO_EXISTING_CHANNELS_DESCRIPTION: string = translationKey(
  "Post updates in channels you already have, while the conditions match.",
);

export const EXISTING_CHANNEL_NAMES_TITLE: string = translationKey("Channels");

export const EXISTING_CHANNEL_NAMES_DESCRIPTIONS: Readonly<
  Record<WorkspaceType, string>
> = {
  [WorkspaceType.Slack]: translationKey(
    "Channel names, separated by commas. Invite the OneUptime app to a private channel first.",
  ),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "Channel names in the team, separated by commas.",
  ),
  [WorkspaceType.Mattermost]: translationKey(
    "Channel names, separated by commas. Add the OneUptime bot to a private channel first.",
  ),
  [WorkspaceType.Matrix]: translationKey(
    "Room names, aliases, or room IDs (!id:server), separated by commas. Invite the OneUptime bot to each room first.",
  ),
};

export const TEAM_TITLE: string = translationKey("Team");

export const TEAM_PLACEHOLDER: string = translationKey("Select a team");

export const EXISTING_CHANNELS_TEAM_DESCRIPTION: string = translationKey(
  "The team whose channels these are.",
);

export const NEW_CHANNEL_TEAM_DESCRIPTION: string = translationKey(
  "The team the channel is created in.",
);

export const ADDITIONAL_TEAMS_TITLE: string =
  translationKey("Additional Teams");

export const ADDITIONAL_TEAMS_DESCRIPTION: string = translationKey(
  "Post to existing channels in more Microsoft Teams teams with this same rule.",
);

export const ADD_ANOTHER_TEAM_BUTTON_TEXT: string =
  translationKey("Add another team");

export const REMOVE_TEAM_BUTTON_TEXT: string = translationKey("Remove team");

/*
 * Slack installed for a whole Enterprise organization, added to two or
 * more of its workspaces: which workspace a rule's channels are in. Left
 * empty, OneUptime uses the organization's default workspace
 * (SlackOrganization).
 */
export const SLACK_WORKSPACE_TITLE: string = translationKey("Slack workspace");

export const SLACK_WORKSPACE_PLACEHOLDER: string =
  translationKey("Default workspace");

export const EXISTING_CHANNELS_SLACK_WORKSPACE_DESCRIPTION: string =
  translationKey(
    "The workspace these channels are in. Leave it empty to look in the default workspace first, then in the others.",
  );

export const NEW_CHANNEL_SLACK_WORKSPACE_DESCRIPTION: string = translationKey(
  "The workspace the channel is created in. Leave it empty to use the default workspace.",
);

export const CREATED_IN_SLACK_WORKSPACE_SENTENCE: string = translationKey(
  "The channel is created in the {{workspace}} workspace.",
);

export const POSTS_IN_SLACK_WORKSPACE_SENTENCE: string = translationKey(
  "Those channels are in the {{workspace}} workspace.",
);

/*
 * Mattermost, whose bot is a member of two or more teams of the server:
 * which team a rule's channels are in. Left empty, OneUptime uses the
 * project's default team (MattermostTeams).
 */
export const MATTERMOST_TEAM_TITLE: string = translationKey("Mattermost team");

export const MATTERMOST_TEAM_PLACEHOLDER: string =
  translationKey("Default team");

export const EXISTING_CHANNELS_MATTERMOST_TEAM_DESCRIPTION: string =
  translationKey(
    "The team these channels are in. Leave it empty to look in the default team first, then in the others.",
  );

export const NEW_CHANNEL_MATTERMOST_TEAM_DESCRIPTION: string = translationKey(
  "The team the channel is created in. Leave it empty to use the default team.",
);

export const CREATED_IN_MATTERMOST_TEAM_SENTENCE: string = translationKey(
  "The channel is created in the {{team}} team.",
);

export const POSTS_IN_MATTERMOST_TEAM_SENTENCE: string = translationKey(
  "Those channels are in the {{team}} team.",
);

/*
 * A rule that picks a Slack workspace OneUptime is no longer added to: on
 * its card, as its Notification Logs and its test say it
 * (SlackOrganization.getNotAddedMessage). It posts nowhere else instead.
 */
export const SLACK_WORKSPACE_NOT_ADDED_NOTE: string = translationKey(
  "OneUptime is no longer added to the {{workspace}} workspace of {{organization}}. Add it again in Slack's organization settings, or pick another workspace on the rule.",
);

// Such a workspace, as the rule form's Slack workspace picker still shows it.
export const SLACK_WORKSPACE_NOT_ADDED_OPTION: string = translationKey(
  "{{workspace}} (OneUptime no longer added)",
);

/*
 * Slack installed for a whole Enterprise organization (GET
 * /slack/workspaces): the workspaces OneUptime is added to, those it was
 * removed from - by the names they had - and the organization's name.
 */
export interface SlackRuleWorkspaces {
  workspaces: Array<SlackOrganizationWorkspace>;
  removedWorkspaces: Array<SlackOrganizationWorkspace>;
  organizationName: string;
}

/*
 * The Slack workspaces a rule picks that OneUptime is no longer added to -
 * for the channels it posts in, and for the channel it creates - each once,
 * by name (the id when its name was never known). None before Slack has
 * listed the organization's workspaces: what it is added to is not known.
 */
export function getRuleWorkspacesNotAdded(data: {
  rule: IncidentNotificationRule | undefined;
  workspaceType: WorkspaceType;
  organization: SlackRuleWorkspaces | undefined;
}): Array<SlackOrganizationWorkspace> {
  const organization: SlackRuleWorkspaces | undefined = data.organization;

  if (
    data.workspaceType !== WorkspaceType.Slack ||
    !data.rule ||
    !organization ||
    (organization.workspaces.length === 0 &&
      organization.removedWorkspaces.length === 0)
  ) {
    return [];
  }

  const picked: Array<string | undefined> = [
    data.rule.shouldPostToExistingChannel ? data.rule.existingTeam : undefined,
    data.rule.shouldCreateNewChannel
      ? data.rule.teamToCreateChannelIn
      : undefined,
  ];

  const notAdded: Array<SlackOrganizationWorkspace> = [];

  for (const id of picked) {
    if (
      !id ||
      organization.workspaces.some(
        (workspace: SlackOrganizationWorkspace): boolean => {
          return workspace.id === id;
        },
      ) ||
      notAdded.some((workspace: SlackOrganizationWorkspace): boolean => {
        return workspace.id === id;
      })
    ) {
      continue;
    }

    notAdded.push(
      organization.removedWorkspaces.find(
        (workspace: SlackOrganizationWorkspace): boolean => {
          return workspace.id === id;
        },
      ) || { id: id, name: id },
    );
  }

  return notAdded;
}

/*
 * A rule that names a Mattermost team the project's bot is no longer a
 * member of: on its card. Its channel is not created there, nor are its
 * channels found - as its Notification Logs and Test Rule say
 * (MattermostUtil) - and it posts in no other team instead.
 */
export const MATTERMOST_TEAM_NOT_JOINED_NOTE: string = translationKey(
  "OneUptime's bot is no longer a member of the {{team}} team. Add the bot back to the team in Mattermost, or pick another team on the rule.",
);

// Such a team, as the rule form's Mattermost team picker still shows it.
export const MATTERMOST_TEAM_NOT_JOINED_OPTION: string = translationKey(
  "{{team}} (bot no longer a member)",
);

/*
 * A project's Mattermost connection (GET /mattermost/connected-teams): the
 * teams its bot is a member of, the default first - listed even when the
 * bot was taken out of it (isBotInDefaultTeam) - the teams it was taken out
 * of, by the names they had, and whether the server has listed the bot's
 * teams at all (MattermostTeams).
 */
export interface MattermostRuleTeams {
  teams: Array<MattermostConnectionTeam>;
  removedTeams: Array<MattermostConnectionTeam>;
  defaultTeamId: string;
  isBotInDefaultTeam: boolean;
  areTeamsListed: boolean;
}

// An id Mattermost made: what OneUptime places in a call (MattermostConnection).
const MATTERMOST_ID_PATTERN: RegExp = /^[a-z0-9]{26}$/;

/*
 * Whether the project's bot is no longer a member of a team, as the server
 * listed its teams last: a team it does not list, or the default team it
 * was taken out of. Not known before the server has listed them; what is
 * not a Mattermost id names no team - the default is used.
 */
export function isMattermostTeamNotJoined(data: {
  connection: MattermostRuleTeams | undefined;
  teamId: string | undefined;
}): boolean {
  const connection: MattermostRuleTeams | undefined = data.connection;
  const teamId: string = data.teamId || "";

  if (
    !connection ||
    !connection.areTeamsListed ||
    !MATTERMOST_ID_PATTERN.test(teamId)
  ) {
    return false;
  }

  if (teamId === connection.defaultTeamId) {
    return !connection.isBotInDefaultTeam;
  }

  return !connection.teams.some((team: MattermostConnectionTeam): boolean => {
    return team.id === teamId;
  });
}

/*
 * The Mattermost teams of `teamIds` the project's bot is no longer a member
 * of - the picks of a rule, or of a summary - each once, by name (the id
 * when its name was never known).
 */
export function getMattermostTeamsNotJoined(data: {
  connection: MattermostRuleTeams | undefined;
  teamIds: Array<string | undefined>;
}): Array<MattermostConnectionTeam> {
  const connection: MattermostRuleTeams | undefined = data.connection;

  if (!connection) {
    return [];
  }

  const notJoined: Array<MattermostConnectionTeam> = [];

  for (const id of data.teamIds) {
    if (
      !id ||
      !isMattermostTeamNotJoined({ connection: connection, teamId: id }) ||
      notJoined.some((team: MattermostConnectionTeam): boolean => {
        return team.id === id;
      })
    ) {
      continue;
    }

    const isTeam: (team: MattermostConnectionTeam) => boolean = (
      team: MattermostConnectionTeam,
    ): boolean => {
      return team.id === id;
    };

    notJoined.push(
      connection.teams.find(isTeam) ||
        connection.removedTeams.find(isTeam) || {
          id: id,
          name: id,
          displayName: id,
        },
    );
  }

  return notJoined;
}

/*
 * The Mattermost teams a rule names that the project's bot is no longer a
 * member of - for the channels it posts in, and for the channel it creates
 * - each once, by name (the id when its name was never known).
 */
export function getRuleTeamsNotJoined(data: {
  rule: IncidentNotificationRule | undefined;
  workspaceType: WorkspaceType;
  connection: MattermostRuleTeams | undefined;
}): Array<MattermostConnectionTeam> {
  if (data.workspaceType !== WorkspaceType.Mattermost || !data.rule) {
    return [];
  }

  return getMattermostTeamsNotJoined({
    connection: data.connection,
    teamIds: [
      data.rule.shouldPostToExistingChannel
        ? data.rule.existingTeam
        : undefined,
      data.rule.shouldCreateNewChannel
        ? data.rule.teamToCreateChannelIn
        : undefined,
    ],
  });
}

/*
 * A Mattermost team picker's options - a rule's, a summary's: the teams the
 * project's bot is a member of, then the picks `notJoined` of teams it was
 * taken out of, each such team said to be so, the default one included.
 */
export function getMattermostTeamOptions(data: {
  connection: MattermostRuleTeams | undefined;
  teams: Array<MattermostConnectionTeam>;
  notJoined: Array<MattermostConnectionTeam>;
  translator: Translator;
}): Array<{ label: string; value: string }> {
  return [
    ...data.teams,
    ...data.notJoined.filter((team: MattermostConnectionTeam): boolean => {
      return !data.teams.some((listed: MattermostConnectionTeam): boolean => {
        return listed.id === team.id;
      });
    }),
  ].map((team: MattermostConnectionTeam): { label: string; value: string } => {
    const name: string = team.displayName || team.name || team.id;

    return {
      label: isMattermostTeamNotJoined({
        connection: data.connection,
        teamId: team.id,
      })
        ? data.translator.translateTemplate(MATTERMOST_TEAM_NOT_JOINED_OPTION, {
            team: name,
          })
        : name,
      value: team.id,
    };
  });
}

export const POST_TO_CHATS_TITLE: string = translationKey("Post to chats");

export const POST_TO_CHATS_DESCRIPTION: string = translationKey(
  "Post updates in group chats and one-on-one chats the OneUptime app was added to.",
);

export const CHATS_TITLE: string = translationKey("Chats");

export const CHATS_PLACEHOLDER: string = translationKey("Select chats");

/*
 * Which chats are listed, and what to do when one is missing or shows an
 * old name. It was a paragraph of four clauses under the field.
 */
export const CHATS_DESCRIPTION: string = translationKey(
  "Chats the OneUptime app was added to in Microsoft Teams. Wrong names? Click Refresh Chats in Project Settings > Workspace > Microsoft Teams.",
);

export const NO_CHATS_DESCRIPTION: string = translationKey(
  "No chats are connected yet. In Microsoft Teams, add the OneUptime app to the chat you want to post to, and it appears here.",
);

// The Video Call step, of the rules that can start a call.
export const VIDEO_CALL_STEP_TITLE: string = translationKey("Video call");

export const VIDEO_CALL_STEP_DESCRIPTIONS: Readonly<
  Partial<Record<NotificationRuleEventType, string>>
> = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Start a dedicated call for the incident when this rule fires.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Start a dedicated call for the alert when this rule fires.",
  ),
};

/*
 * The rule's card: which records the rule is for - titled as the
 * Conditions step asks it, NOTIFICATION_RULE_CONDITIONS_TITLES - then what
 * it does with them. It was "When", whose translations are the "when?" of a
 * time ("Wann", "タイミング"): the key also names the time columns of the
 * AI logs.
 */
export const RULE_THEN_TITLE: string = translationKey("Then");
export const RULE_SUMMARY_TITLE: string = translationKey("What this rule does");

// A rule without conditions, on its card.
export const NO_CONDITIONS_SENTENCES: ByEventType = {
  [NotificationRuleEventType.Incident]: translationKey("Every incident."),
  [NotificationRuleEventType.Alert]: translationKey("Every alert."),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Every incident episode.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Every alert episode.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Every maintenance event.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey("Every monitor."),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Every on-call policy.",
  ),
  [NotificationRuleEventType.SecurityCase]: translationKey(
    "Every security case.",
  ),
  [NotificationRuleEventType.SecurityHunt]: translationKey("Every hunt."),
  [NotificationRuleEventType.ServiceLevelObjective]:
    translationKey("Every SLO."),
};

/*
 * The sentences that say what a rule does. A channel's name is the one an
 * example record's channel gets (ChannelNamePreview), as the workspace
 * shows it: #inc-42 in Slack, inc-42 in Microsoft Teams.
 */
export const CREATES_CHANNEL_SENTENCES: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Creates a channel like {{channel}} for each incident.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Creates a channel like {{channel}} for each alert.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Creates a channel like {{channel}} for each incident episode.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Creates a channel like {{channel}} for each alert episode.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Creates a channel like {{channel}} for each maintenance event.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Creates a channel like {{channel}} for each monitor.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Creates a channel like {{channel}} for each on-call policy.",
  ),
};

// Without a name to show: the project's number prefixes are not known.
export const CREATES_CHANNEL_WITHOUT_NAME_SENTENCES: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Creates a channel for each incident.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Creates a channel for each alert.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Creates a channel for each incident episode.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Creates a channel for each alert episode.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Creates a channel for each maintenance event.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Creates a channel for each monitor.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Creates a channel for each on-call policy.",
  ),
};

export const INVITES_SENTENCE: string = translationKey("Invites {{people}}.");

export const INVITES_NOBODY_SENTENCE: string = translationKey(
  "Invites nobody to the channel: add people to it yourself.",
);

// The people a rule adds, as the invites sentence lists them.
export const INVITEE_PHRASES: Readonly<
  Record<NotificationRuleInvitee, string>
> = {
  [NotificationRuleInvitee.OnCallResponders]: translationKey(
    "on-call responders as they are paged",
  ),
  [NotificationRuleInvitee.IncidentRoles]: translationKey(
    "the Incident Commander and other incident roles as they are assigned",
  ),
  [NotificationRuleInvitee.Owners]: translationKey("owners as they are added"),
};

// The people and teams a rule names, when it names nobody else.
export const NAMED_PEOPLE_PHRASE: string = translationKey(
  "{{names}} when the channel is created",
);

/*
 * The people and teams a rule names, in a sentence of their own after the
 * kinds of people it invites - as the form asks them, under "Also invite".
 * They were the last item of one list: "... and owners as they are added
 * and Alice Smith, Bob Jones and Platform when the channel is created".
 */
export const ALSO_INVITES_SENTENCE: string = translationKey(
  "Also invites {{names}} when the channel is created.",
);

/*
 * The on-call schedules a rule names, whose on-call person joins its
 * channel without being paged: a sentence of their own, after the people
 * and teams it names.
 */
export const INVITES_ON_CALL_SENTENCE: string = translationKey(
  "Invites whoever is on call in {{schedules}} when the channel is created.",
);

export const ALSO_INVITES_ON_CALL_SENTENCE: string = translationKey(
  "Also invites whoever is on call in {{schedules}} when the channel is created.",
);

// Microsoft Teams: they are @mentioned in the channel instead.
export const MENTIONS_ON_CALL_SENTENCE: string = translationKey(
  "Mentions whoever is on call in {{schedules}} when the channel is created.",
);

export const TEAMS_EVERYONE_SENTENCE: string = translationKey(
  "Everyone in {{team}} can open the channel.",
);

export const TEAMS_EVERYONE_WITHOUT_TEAM_SENTENCE: string = translationKey(
  "Everyone in the team can open the channel.",
);

export const ARCHIVES_SENTENCES: ByChannelEventType = {
  [NotificationRuleEventType.Incident]: translationKey(
    "Archives the channel when the incident is resolved.",
  ),
  [NotificationRuleEventType.Alert]: translationKey(
    "Archives the channel when the alert is resolved.",
  ),
  [NotificationRuleEventType.IncidentEpisode]: translationKey(
    "Archives the channel when the incident episode is resolved.",
  ),
  [NotificationRuleEventType.AlertEpisode]: translationKey(
    "Archives the channel when the alert episode is resolved.",
  ),
  [NotificationRuleEventType.ScheduledMaintenance]: translationKey(
    "Archives the channel when the event is completed.",
  ),
  [NotificationRuleEventType.Monitor]: translationKey(
    "Archives the channel when the monitor is deleted.",
  ),
  [NotificationRuleEventType.OnCallDutyPolicy]: translationKey(
    "Archives the channel when the on-call policy is deleted.",
  ),
};

// The rule keeps the channel's topic up to date (KEEP_TOPIC_TITLES).
export const KEEPS_TOPIC_SENTENCES: Readonly<Record<WorkspaceType, string>> = {
  [WorkspaceType.Slack]: translationKey("Keeps the channel topic up to date."),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "Keeps the channel topic up to date.",
  ),
  [WorkspaceType.Mattermost]: translationKey(
    "Keeps the channel header up to date.",
  ),
  [WorkspaceType.Matrix]: translationKey("Keeps the channel topic up to date."),
};

/*
 * Whether the rule keeps its channel's topic up to date, as it acts: where
 * the channel shows one, unless the rule's switch is off - a rule saved
 * before the switch keeps it too (WorkspaceChannelTopicSetting).
 */
export function isKeepingChannelTopic(data: {
  rule: Partial<IncidentNotificationRule> | undefined;
  eventType: NotificationRuleEventType;
  workspaceType: WorkspaceType;
}): boolean {
  return (
    WorkspaceChannelTopicSetting.isOffered({
      workspaceType: data.workspaceType,
      eventType: data.eventType,
    }) && WorkspaceChannelTopicSetting.isKeptByRule(data.rule)
  );
}

export const POSTS_IN_CHANNELS_SENTENCE: string = translationKey(
  "Posts updates in {{channels}}.",
);

export const POSTS_IN_CHATS_SENTENCE: string = translationKey(
  "Posts updates in the chats {{chats}}.",
);

// One chat is one chat: "in the chats On-call leads" read as several.
export const POSTS_IN_CHAT_SENTENCE: string = translationKey(
  "Posts updates in the chat {{chat}}.",
);

export const NOTHING_CHOSEN_SENTENCE: string = translationKey(
  "Pick where this rule posts: existing channels, a channel of its own for each one, or both.",
);

// A rule that only posts has no channel of its own to offer.
export const POSTS_ONLY_NOTHING_CHOSEN_SENTENCES: Readonly<
  Record<WorkspaceType, string>
> = {
  [WorkspaceType.Slack]: translationKey(
    "Name the channels this rule posts in.",
  ),
  [WorkspaceType.MicrosoftTeams]: translationKey(
    "Pick where this rule posts: existing channels, chats, or both.",
  ),
  [WorkspaceType.Mattermost]: translationKey(
    "Name the channels this rule posts in.",
  ),
  [WorkspaceType.Matrix]: translationKey(
    "Name the Matrix rooms this rule posts in.",
  ),
};

// What is still to choose, while the rule posts nowhere.
export function getNothingChosenSentence(data: {
  eventType: NotificationRuleEventType;
  workspaceType: WorkspaceType;
}): string {
  return canRuleCreateChannel(data.eventType)
    ? NOTHING_CHOSEN_SENTENCE
    : POSTS_ONLY_NOTHING_CHOSEN_SENTENCES[data.workspaceType];
}

/*
 * What the summary needs besides the rule: the names of what it refers to,
 * already found (users, teams, Microsoft Teams teams and chats), and the
 * name an example record's channel gets, as the workspace shows it.
 */
export interface NotificationRuleSummaryInput {
  rule: Partial<IncidentNotificationRule> | undefined;
  eventType: NotificationRuleEventType;
  workspaceType: WorkspaceType;
  translator: Translator;
  // "#inc-42", or undefined when it is not known yet.
  exampleChannelName?: string | undefined;
  userNames: Array<string>;
  teamNames: Array<string>;
  // The on-call schedules whose on-call person joins the channel.
  scheduleNames?: Array<string> | undefined;
  // The Microsoft Teams team the channel is created in, by its name.
  channelTeamName?: string | undefined;
  // Microsoft Teams team names keyed by team id, for multi-team channel lists.
  microsoftTeamsTeamNamesById?: Record<string, string> | undefined;
  /*
   * Slack installed for a whole Enterprise organization: the workspace the
   * channel is created in, and the one the channels it posts in are in, by
   * name - when the rule names them.
   */
  channelWorkspaceName?: string | undefined;
  existingChannelsWorkspaceName?: string | undefined;
  /*
   * Mattermost, whose bot is in several teams: the team the channel is
   * created in, and the one the channels it posts in are in, by name -
   * when the rule names them.
   */
  channelMattermostTeamName?: string | undefined;
  existingChannelsMattermostTeamName?: string | undefined;
  chatNames: Array<string>;
}

// The channels a rule names, as people wrote them, each once.
export function getExistingChannelNames(value: unknown): Array<string> {
  if (typeof value !== "string") {
    return [];
  }

  const names: Array<string> = [];

  for (const part of value.split(",")) {
    const name: string = part.trim();

    if (name && !names.includes(name)) {
      names.push(name);
    }
  }

  return names;
}

/*
 * The sentences that say what a rule does, in the reader's language, in
 * the order the rule acts: its own channel and who joins it, then the
 * channels and chats it posts in, then how much of a description it shows
 * there, when that is not all of it. A rule that only posts (a security
 * case's) never creates a channel, whatever it holds, so it says none.
 */
export function getNotificationRuleSummary(
  input: NotificationRuleSummaryInput,
): Array<string> {
  const rule: Partial<IncidentNotificationRule> = input.rule || {};
  const translator: Translator = input.translator;
  const sentences: Array<string> = [];
  const channelEventType: ChannelRecordEventType | null = canRuleCreateChannel(
    input.eventType,
  )
    ? input.eventType
    : null;

  if (rule.shouldCreateNewChannel && channelEventType) {
    sentences.push(
      input.exampleChannelName
        ? translator.translateTemplate(
            CREATES_CHANNEL_SENTENCES[channelEventType],
            { channel: input.exampleChannelName },
          )
        : translator.translateText(
            CREATES_CHANNEL_WITHOUT_NAME_SENTENCES[channelEventType],
          ) || "",
    );

    if (input.workspaceType === WorkspaceType.MicrosoftTeams) {
      sentences.push(
        input.channelTeamName
          ? translator.translateTemplate(TEAMS_EVERYONE_SENTENCE, {
              team: input.channelTeamName,
            })
          : translator.translateText(TEAMS_EVERYONE_WITHOUT_TEAM_SENTENCE) ||
              "",
      );

      const scheduleNames: Array<string> = input.scheduleNames || [];

      if (scheduleNames.length > 0) {
        sentences.push(
          translator.translateTemplate(MENTIONS_ON_CALL_SENTENCE, {
            schedules: composedValue((sentence: Translator): string => {
              return formatNameList(scheduleNames, "and", sentence);
            }),
          }),
        );
      }
    } else {
      if (
        input.workspaceType === WorkspaceType.Slack &&
        input.channelWorkspaceName
      ) {
        sentences.push(
          translator.translateTemplate(CREATED_IN_SLACK_WORKSPACE_SENTENCE, {
            workspace: input.channelWorkspaceName,
          }),
        );
      }

      if (
        input.workspaceType === WorkspaceType.Mattermost &&
        input.channelMattermostTeamName
      ) {
        sentences.push(
          translator.translateTemplate(CREATED_IN_MATTERMOST_TEAM_SENTENCE, {
            team: input.channelMattermostTeamName,
          }),
        );
      }

      sentences.push(...getInvitesSentences(input));

      // Not Microsoft Teams either: its channel shows no topic.
      if (
        isKeepingChannelTopic({
          rule: rule,
          eventType: input.eventType,
          workspaceType: input.workspaceType,
        })
      ) {
        sentences.push(
          translator.translateText(
            KEEPS_TOPIC_SENTENCES[input.workspaceType],
          ) || "",
        );
      }

      // Slack only: OneUptime cannot archive a Microsoft Teams channel.
      if (rule.archiveChannelAutomatically) {
        sentences.push(
          translator.translateText(ARCHIVES_SENTENCES[channelEventType]) || "",
        );
      }
    }
  }

  if (rule.shouldPostToExistingChannel) {
    const primaryChannels: Array<string> = getExistingChannelNames(
      rule.existingChannelNames,
    );

    const additionalEntries: Array<{
      teamId: string;
      channels: Array<string>;
    }> = (rule.additionalExistingTeamChannels || [])
      .map(
        (entry: {
          teamId: string;
          channelNames: string;
        }): { teamId: string; channels: Array<string> } => {
          return {
            teamId: entry?.teamId?.trim() || "",
            channels: getExistingChannelNames(entry?.channelNames),
          };
        },
      )
      .filter((entry: { teamId: string; channels: Array<string> }): boolean => {
        return entry.channels.length > 0;
      });

    const hasAdditionalTeams: boolean = additionalEntries.length > 0;
    const teamNamesById: Record<string, string> =
      input.microsoftTeamsTeamNamesById || {};

    const formatTeamChannel: (
      channelName: string,
      teamId: string | undefined,
    ) => string = (channelName: string, teamId: string | undefined): string => {
      if (!hasAdditionalTeams) {
        return channelName;
      }

      const teamName: string | undefined = teamId
        ? teamNamesById[teamId]
        : undefined;

      return teamName ? `${channelName} (${teamName})` : channelName;
    };

    const channels: Array<string> = [];

    for (const channelName of primaryChannels) {
      const display: string = formatTeamChannel(channelName, rule.existingTeam);

      if (!channels.includes(display)) {
        channels.push(display);
      }
    }

    for (const entry of additionalEntries) {
      for (const channelName of entry.channels) {
        const display: string = formatTeamChannel(channelName, entry.teamId);

        if (!channels.includes(display)) {
          channels.push(display);
        }
      }
    }

    if (channels.length > 0) {
      sentences.push(
        translator.translateTemplate(POSTS_IN_CHANNELS_SENTENCE, {
          channels: composedValue((sentence: Translator): string => {
            return formatNameList(channels, "and", sentence);
          }),
        }),
      );

      if (
        input.workspaceType === WorkspaceType.Slack &&
        input.existingChannelsWorkspaceName
      ) {
        sentences.push(
          translator.translateTemplate(POSTS_IN_SLACK_WORKSPACE_SENTENCE, {
            workspace: input.existingChannelsWorkspaceName,
          }),
        );
      }

      if (
        input.workspaceType === WorkspaceType.Mattermost &&
        input.existingChannelsMattermostTeamName
      ) {
        sentences.push(
          translator.translateTemplate(POSTS_IN_MATTERMOST_TEAM_SENTENCE, {
            team: input.existingChannelsMattermostTeamName,
          }),
        );
      }
    }
  }

  if (
    input.workspaceType === WorkspaceType.MicrosoftTeams &&
    rule.shouldPostToExistingChat &&
    input.chatNames.length > 0
  ) {
    sentences.push(
      input.chatNames.length === 1
        ? translator.translateTemplate(POSTS_IN_CHAT_SENTENCE, {
            chat: input.chatNames[0]!,
          })
        : translator.translateTemplate(POSTS_IN_CHATS_SENTENCE, {
            chats: composedValue((sentence: Translator): string => {
              return formatNameList(input.chatNames, "and", sentence);
            }),
          }),
    );
  }

  // A rule that posts nowhere yet has nothing to leave out.
  if (sentences.length > 0 && canChooseDescription(input.eventType)) {
    sentences.push(
      translator.translateText(
        DESCRIPTION_TO_POST_COPY[getDescriptionToPost(rule)].sentence,
      ) || "",
    );
  }

  return sentences.filter((sentence: string): boolean => {
    return Boolean(sentence);
  });
}

/*
 * Who the rule invites to its channel: the kinds of people the record has,
 * as they join it, in one sentence, then the people and teams the rule
 * names, in one of their own ("Also invites Alice Smith and Platform when
 * the channel is created."), then whoever is on call in the schedules it
 * names, in a last one. A rule that names people only invites them in the
 * first, and one that names only schedules says so in its only sentence.
 */
function getInvitesSentences(
  input: NotificationRuleSummaryInput,
): Array<string> {
  const translator: Translator = input.translator;

  const invitees: Array<NotificationRuleInvitee> =
    NotificationRuleInvites.getInvited({
      rule: input.rule,
      eventType: input.eventType,
    });

  const names: Array<string> = [...input.userNames, ...input.teamNames];
  const scheduleNames: Array<string> = input.scheduleNames || [];

  if (
    invitees.length === 0 &&
    names.length === 0 &&
    scheduleNames.length === 0
  ) {
    return [translator.translateText(INVITES_NOBODY_SENTENCE) || ""];
  }

  const namedPeople: (sentence: Translator) => string = (
    sentence: Translator,
  ): string => {
    return formatNameList(names, "and", sentence);
  };

  const sentences: Array<string> = [];

  if (invitees.length > 0) {
    sentences.push(
      translator.translateTemplate(INVITES_SENTENCE, {
        people: composedValue((sentence: Translator): string => {
          return formatNameList(
            invitees.map((invitee: NotificationRuleInvitee): string => {
              return sentence.translateText(INVITEE_PHRASES[invitee]) || "";
            }),
            "and",
            sentence,
          );
        }),
      }),
    );
  }

  if (names.length > 0) {
    sentences.push(
      sentences.length === 0
        ? translator.translateTemplate(INVITES_SENTENCE, {
            people: composedValue((sentence: Translator): string => {
              return sentence.translateTemplate(NAMED_PEOPLE_PHRASE, {
                names: namedPeople(sentence),
              });
            }),
          })
        : translator.translateTemplate(ALSO_INVITES_SENTENCE, {
            names: composedValue(namedPeople),
          }),
    );
  }

  if (scheduleNames.length > 0) {
    sentences.push(
      translator.translateTemplate(
        sentences.length === 0
          ? INVITES_ON_CALL_SENTENCE
          : ALSO_INVITES_ON_CALL_SENTENCE,
        {
          schedules: composedValue((sentence: Translator): string => {
            return formatNameList(scheduleNames, "and", sentence);
          }),
        },
      ),
    );
  }

  return sentences;
}
