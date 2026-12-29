import FilterCondition from "../../Filter/FilterCondition";
import NotificationRuleCondition from "./NotificationRuleCondition";
import { NotificationRuleDescription } from "./NotificationRuleDescription";
import { NotificationRuleUpdateKind } from "./NotificationRuleUpdates";

/*
 * One additional (team, existing channels) destination on a workspace
 * notification rule, used when a single Microsoft Teams rule posts to
 * existing channels across more than one team.
 */
export interface ExistingTeamChannels {
  teamId: string;
  channelNames: string; // separate by comma
}

export default interface BaseNotificationRule {
  _type: string;
  // filters for notification rule
  filterCondition: FilterCondition; // AND or OR. Default is AND
  filters: Array<NotificationRuleCondition>; // if this array is empty then it will be considered as all filters are matched.

  shouldPostToExistingChannel: boolean;
  existingChannelNames: string; // separate by comma
  /*
   * Where the existing channels are: a Microsoft Teams team, a workspace of
   * a Slack Enterprise organization, or a team of the Mattermost server.
   * Slack and Mattermost rules may leave it empty for the default one.
   */
  existingTeam?: string;

  /*
   * Additional Microsoft Teams (team, channels) destinations when a single
   * rule posts to channels in more than one team. Kept alongside existingTeam
   * and existingChannelNames so single-team rules and existing API/Terraform
   * payloads stay unchanged.
   */
  additionalExistingTeamChannels?: Array<ExistingTeamChannels> | undefined;

  // Post to group / personal chats (for MS Teams only).
  shouldPostToExistingChat?: boolean;
  existingChatIds?: Array<string>; // Teams chat ids the OneUptime app has been added to.

  /*
   * The updates the rule posts in its channels and chats, for the kinds of
   * rule that choose them (NotificationRuleUpdates): left out, or null,
   * every update. The record's first message and a video call's Join button
   * are posted whatever it lists.
   *
   * null says every update out loud. A new rule of a kind that starts on
   * chosen updates - an on-call policy's - gets them when its JSON leaves
   * the list out, and an edit that leaves it out keeps the rule's (#7971):
   * null is how the API, Terraform and the Dashboard's Every update ask for
   * every update there (NotificationRuleUpdates.withNewRuleUpdates,
   * withKeptUpdates).
   */
  updatesToPost?: Array<NotificationRuleUpdateKind> | null | undefined;

  /*
   * On-call policy rules only: whether a hand-off's line mentions - so
   * notifies - the person who comes on call, by the account they connected
   * in the workspace (issue #7968). Off unless it is true: a channel that
   * hears every hand-off is not pinged by each one. Who is next is never
   * mentioned.
   */
  shouldMentionWhoIsOnCall?: boolean | undefined;

  /*
   * Existing channels only, for lifecycle records that post an initial
   * announcement card (Incident, Alert, IncidentEpisode, AlertEpisode,
   * ScheduledMaintenance): whether follow-up updates are posted as replies
   * in the thread of that first message instead of as separate top-level
   * messages (issue #12997). Never applies to dedicated per-record channels.
   * Off unless it is true.
   */
  shouldPostUpdatesInThread?: boolean | undefined;

  /*
   * Slack only, when shouldPostUpdatesInThread is true: whether key updates
   * (Key updates only for that record type, video calls, and critical
   * on-call alarms) are also mirrored to the channel feed via Slack's
   * reply_broadcast while staying part of the thread timeline. Off unless
   * both shouldPostUpdatesInThread and this flag are true.
   */
  shouldBroadcastKeyUpdatesInChannel?: boolean | undefined;

  /*
   * How much of the record's description the rule's messages show, for the
   * kinds of rule whose messages carry one (NotificationRuleDescription):
   * all of it, its first lines with a link to the rest, or none of it. Left
   * out, or null, all of it.
   */
  descriptionToPost?: NotificationRuleDescription | null | undefined;
}

export interface ExistingTeamChannelGroup {
  teamId?: string | undefined;
  channelNames: Array<string>;
}

export function splitExistingChannelNames(
  raw: string | undefined,
): Array<string> {
  if (!raw) {
    return [];
  }

  return raw
    .split(",")
    .map((name: string): string => {
      return name.trim();
    })
    .filter((name: string): boolean => {
      return name.length > 0;
    });
}

/*
 * Every (team, existing channels) group a rule posts to: the primary
 * existingTeam + existingChannelNames entry first, followed by any entries in
 * additionalExistingTeamChannels. Empty entries are omitted.
 */
export function getExistingTeamChannelGroups(
  rule: Partial<BaseNotificationRule> | undefined,
): Array<ExistingTeamChannelGroup> {
  if (!rule || !rule.shouldPostToExistingChannel) {
    return [];
  }

  const groups: Array<ExistingTeamChannelGroup> = [];

  const primaryChannels: Array<string> = splitExistingChannelNames(
    rule.existingChannelNames,
  );

  if (primaryChannels.length > 0) {
    groups.push({
      teamId: rule.existingTeam?.trim() || undefined,
      channelNames: primaryChannels,
    });
  }

  if (Array.isArray(rule.additionalExistingTeamChannels)) {
    for (const entry of rule.additionalExistingTeamChannels) {
      if (!entry) {
        continue;
      }

      const channels: Array<string> = splitExistingChannelNames(
        entry.channelNames,
      );

      if (channels.length === 0) {
        continue;
      }

      groups.push({
        teamId: entry.teamId?.trim() || undefined,
        channelNames: channels,
      });
    }
  }

  return groups;
}

export function getAllExistingChannelNames(
  rule: Partial<BaseNotificationRule> | undefined,
): Array<string> {
  const names: Array<string> = [];

  for (const group of getExistingTeamChannelGroups(rule)) {
    for (const name of group.channelNames) {
      if (!names.includes(name)) {
        names.push(name);
      }
    }
  }

  return names;
}
