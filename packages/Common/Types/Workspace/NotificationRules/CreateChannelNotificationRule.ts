import ObjectID from "../../ObjectID";
import BaseNotificationRule from "./BaseNotificationRule";

export default interface CreateChannelNotificationRule
  extends BaseNotificationRule {
  _type: string;

  // if filters match then do:
  shouldCreateNewChannel: boolean;
  /*
   * Where the channel is created: a Microsoft Teams team, a workspace of a
   * Slack Enterprise organization, or a team of the Mattermost server.
   * Slack and Mattermost rules may leave it empty for the default one.
   */
  teamToCreateChannelIn?: string;
  inviteTeamsToNewChannel: Array<ObjectID>;
  inviteUsersToNewChannel: Array<ObjectID>;
  /*
   * On-call schedules whose on-call person joins each channel the rule
   * creates: whoever each schedule's page names as on call when the channel
   * is created, without paging them (WorkspaceScheduleOnCall). Slack adds
   * them to the channel; Microsoft Teams, which adds nobody to a channel,
   * @mentions them in it (ChannelMembersNotAddedNotice). Optional: a rule
   * saved before it names none.
   */
  inviteOnCallSchedulesToNewChannel?: Array<ObjectID> | undefined;
  /*
   * Who else joins the channel, as they join the record
   * (NotificationRuleInvites): its owners, and for an incident or an
   * incident episode the people given an incident role - the Incident
   * Commander and the others. A rule that does not say about roles adds them
   * when it adds owners or on-call responders.
   */
  shouldInviteOwnersToNewChannel: boolean;
  shouldInviteIncidentRolesToNewChannel?: boolean | undefined;
  /*
   * The prefix of the channels the rule creates (Channel Name Prefix in the
   * rule form): prod- names incident INC-42's channel prod-inc-42. Optional:
   * without one - empty, or only spaces - the channel is the record's own
   * name, inc-42 (Utils/Workspace/WorkspaceChannelName).
   */
  newChannelTemplateName?: string | undefined;

  /*
   * if selected this would archive channel when incident, alert, scheduled maintenance reaches the last state (is resolved)
   * This would only archive the channel which was created.
   */
  archiveChannelAutomatically: boolean;

  /*
   * Whether the channel's topic says the record's severity, state,
   * Incident Commander and title, and changes as they do (Slack's topic,
   * Mattermost's header, a Matrix room's topic: WorkspaceChannelTopic,
   * #13788). On unless it is false: a rule saved before the switch keeps
   * its channels' topics up to date too (WorkspaceChannelTopicSetting).
   */
  keepChannelTopicUpToDate?: boolean | undefined;
}
