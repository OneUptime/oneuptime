import React, { FunctionComponent, ReactElement } from "react";
import IncidentNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import Columns from "Common/UI/Components/ModelTable/Columns";
import FieldType from "Common/UI/Components/Types/FieldType";
import NotificationRuleConditions from "./NotificationRuleViewConditions";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Label from "Common/Models/DatabaseModels/Label";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import SecurityCasePriority from "Common/Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import VideoCallConnection from "Common/Models/DatabaseModels/VideoCallConnection";
import {
  MattermostConnectionTeam,
  MicrosoftTeamsChat,
  MicrosoftTeamsTeam,
  SlackOrganizationWorkspace,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import { WorkspaceChannelNumberPrefixes } from "Common/Utils/Workspace/WorkspaceChannelName";
import NotificationRuleSummary from "../NotificationRuleForm/NotificationRuleSummary";
import {
  getRuleTeamsNotJoined,
  getRuleWorkspacesNotAdded,
  MATTERMOST_TEAM_NOT_JOINED_NOTE,
  MattermostRuleTeams,
  NO_CONDITIONS_SENTENCES,
  NOTIFICATION_RULE_CONDITIONS_TITLES,
  RULE_THEN_TITLE,
  SLACK_WORKSPACE_NOT_ADDED_NOTE,
  SlackRuleWorkspaces,
} from "../NotificationRuleForm/NotificationRuleCopy";
import VideoCallRuleSummary from "./VideoCallRuleSummary";
import UpdatesRuleSummary from "./UpdatesRuleSummary";
import WorkspaceBrokenStatus, {
  WorkspaceBrokenScope,
} from "../WorkspaceBrokenStatus";
import NotificationRuleUpdates, {
  NotificationRuleUpdatesChoice,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { isUpdatesEventType } from "../NotificationRuleForm/NotificationRuleUpdatesCopy";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import IconProp from "Common/Types/Icon/IconProp";

/*
 * A WORKSPACE NOTIFICATION RULE'S CARD: WHICH RECORDS, THEN WHAT.
 *
 *   Rule Name        Acknowledged incidents
 *   Which incidents  Incident State  is any of  (Acknowledged)
 *   Then             - Creates a channel like #ack-inc-42 for each incident.
 *                    - Invites on-call responders as they are paged, the
 *                      Incident Commander and other incident roles as they
 *                      are assigned and owners as they are added.
 *                    - Archives the channel when the incident is resolved.
 *   Updates          Key updates only
 *                    Resolved and reopened · Severity changes · Public
 *                    notes · Postmortem
 *   Video Call       Starts a Zoom call with Zoom (Ops)
 *
 * "Which incidents" and "Then" are the rule form's own words: the
 * Conditions step asks "Which incidents", the Destination step opens with
 * "Then, in Slack".
 *
 * Each is a row of the rule's card of its own (a column of the rules list),
 * so the rows line up and the list's Customize Columns names every one. A
 * rule without a description, or without a video call, leaves that row off
 * its card instead of drawing a label over nothing - and so does a rule
 * that posts every update, as rules always did: the Updates row is for
 * the rules that leave some out.
 *
 * The card listed every switch the rule holds, Yes or No, a dozen rows a
 * rule. Then When and Then were a card inside a row with no name - the
 * Customize Columns list showed a box with no name for it - and the name of
 * the channel the rule creates was said twice: in Then, and in a Channel
 * Name Prefix row of its own.
 */

// Which records the rule is for: its conditions, or every record.
export interface NotificationRuleWhenProps {
  rule: IncidentNotificationRule | undefined;
  eventType: NotificationRuleEventType;
  /*
   * The monitors, labels, SLOs, policies, people and teams the rules hold,
   * read by their ids: each undefined until read (#10646, #10689).
   */
  monitors?: Array<Monitor> | undefined;
  labels?: Array<Label> | undefined;
  alertStates: Array<AlertState>;
  alertSeverities: Array<AlertSeverity>;
  incidentSeverities: Array<IncidentSeverity>;
  incidentStates: Array<IncidentState>;
  scheduledMaintenanceStates: Array<ScheduledMaintenanceState>;
  // A security case rule's: the project's own case priorities and statuses.
  securityCasePriorities?: Array<SecurityCasePriority> | undefined;
  securityCaseStatuses?: Array<SecurityCaseStatus> | undefined;
  // An SLO rule's: the project's SLOs, to name the ones it picks.
  serviceLevelObjectives?: Array<ServiceLevelObjective> | undefined;
  // An on-call rule's: the project's policies, to name the ones it picks.
  onCallDutyPolicies?: Array<OnCallDutyPolicy> | undefined;
  // The people and teams an owners condition picks, as above.
  users?: Array<User> | undefined;
  teams?: Array<Team> | undefined;
  monitorStatus: Array<MonitorStatus>;
  // Whether they are being read: a value not read yet is a placeholder.
  isNamingValues?: boolean | undefined;
}

export const NotificationRuleWhen: FunctionComponent<
  NotificationRuleWhenProps
> = (props: NotificationRuleWhenProps): ReactElement => {
  const translator: Translator = useTranslator();

  if (!props.rule?.filters || props.rule.filters.length === 0) {
    return (
      <div
        className="text-sm text-gray-700"
        data-testid="notification-rule-no-conditions"
      >
        {translator.translateText(NO_CONDITIONS_SENTENCES[props.eventType])}
      </div>
    );
  }

  return (
    <NotificationRuleConditions
      monitors={props.monitors}
      labels={props.labels}
      alertStates={props.alertStates}
      alertSeverities={props.alertSeverities}
      incidentSeverities={props.incidentSeverities}
      incidentStates={props.incidentStates}
      scheduledMaintenanceStates={props.scheduledMaintenanceStates}
      securityCasePriorities={props.securityCasePriorities}
      securityCaseStatuses={props.securityCaseStatuses}
      serviceLevelObjectives={props.serviceLevelObjectives}
      onCallDutyPolicies={props.onCallDutyPolicies}
      users={props.users}
      teams={props.teams}
      monitorStatus={props.monitorStatus}
      isNamingValues={props.isNamingValues}
      filterCondition={props.rule.filterCondition}
      criteriaFilters={props.rule.filters}
    />
  );
};

// What the rule does with them, in sentences (NotificationRuleSummary).
export interface NotificationRuleThenProps {
  rule: IncidentNotificationRule | undefined;
  eventType: NotificationRuleEventType;
  workspaceType: WorkspaceType;
  /*
   * Who the rules invite, read by their ids (#10689): each undefined until
   * read. While they are read, a rule that invites one says so once they
   * are named; one never read names nobody it cannot.
   */
  teams?: Array<Team> | undefined;
  users?: Array<User> | undefined;
  onCallSchedules?: Array<OnCallDutyPolicySchedule> | undefined;
  isNamingValues?: boolean | undefined;
  microsoftTeamsTeams?: Array<MicrosoftTeamsTeam> | undefined;
  microsoftTeamsChats?: Array<MicrosoftTeamsChat> | undefined;
  // A Slack Enterprise organization's workspaces, to name the one a rule picks.
  slackWorkspaces?: Array<SlackOrganizationWorkspace> | undefined;
  /*
   * Slack installed for a whole Enterprise organization: its workspaces and
   * those OneUptime was removed from, to say when the rule picks one of
   * those. Undefined for any other connection.
   */
  slackOrganization?: SlackRuleWorkspaces | undefined;
  // The Mattermost teams the project's bot is in, to name the one a rule picks.
  mattermostTeams?: Array<MattermostConnectionTeam> | undefined;
  /*
   * The same connection, with the teams the bot was taken out of, to say
   * when the rule names one of those. Undefined for any other connection.
   */
  mattermostConnection?: MattermostRuleTeams | undefined;
  // For the example of the name of the channel the rule creates.
  numberPrefixes?: WorkspaceChannelNumberPrefixes | undefined;
  exampleRecordName?: string | undefined;
}

// What stops a rule from doing what it says, under what it does.
const RuleWarning: FunctionComponent<{
  dataTestId: string;
  text: string;
}> = (props: { dataTestId: string; text: string }): ReactElement => {
  return (
    <p
      data-testid={props.dataTestId}
      className="mt-2 flex items-start gap-2 text-sm text-amber-900"
    >
      <Icon
        icon={IconProp.Alert}
        className="mt-0.5 h-4 w-4 flex-none text-amber-600"
      />
      <span className="min-w-0 text-pretty">{props.text}</span>
    </p>
  );
};

export const NotificationRuleThen: FunctionComponent<
  NotificationRuleThenProps
> = (props: NotificationRuleThenProps): ReactElement => {
  const translator: Translator = useTranslator();

  // The Slack workspaces the rule picks that OneUptime is no longer added to.
  const notAdded: Array<SlackOrganizationWorkspace> = getRuleWorkspacesNotAdded(
    {
      rule: props.rule,
      workspaceType: props.workspaceType,
      organization: props.slackOrganization,
    },
  );

  const organizationName: string =
    props.slackOrganization?.organizationName ||
    translator.translateText("Slack") ||
    "Slack";

  // The Mattermost teams the rule names that the project's bot is no longer in.
  const notJoined: Array<MattermostConnectionTeam> = getRuleTeamsNotJoined({
    rule: props.rule,
    workspaceType: props.workspaceType,
    connection: props.mattermostConnection,
  });

  /*
   * Who the rule invites, while their names are read: the summary would
   * say the rule invites nobody it cannot name yet (#10689).
   */
  const invites: Record<string, unknown> = (props.rule || {}) as Record<
    string,
    unknown
  >;
  const holdsAny: (key: string) => boolean = (key: string): boolean => {
    const ids: unknown = invites[key];
    return Array.isArray(ids) && ids.length > 0;
  };
  const isNamingInvitees: boolean =
    Boolean(props.isNamingValues) &&
    (((holdsAny("inviteUsersToNewChannel") ||
      holdsAny("inviteTeamsToNewChannel")) &&
      (!props.users || !props.teams)) ||
      (holdsAny("inviteOnCallSchedulesToNewChannel") &&
        !props.onCallSchedules));

  if (isNamingInvitees) {
    return (
      <div data-testid="notification-rule-summary-loading">
        <InlineValueSkeleton />
      </div>
    );
  }

  return (
    <div>
      <NotificationRuleSummary
        rule={props.rule}
        eventType={props.eventType}
        workspaceType={props.workspaceType}
        users={props.users || []}
        teams={props.teams || []}
        onCallSchedules={props.onCallSchedules}
        microsoftTeamsTeams={props.microsoftTeamsTeams}
        microsoftTeamsChats={props.microsoftTeamsChats}
        slackWorkspaces={props.slackWorkspaces}
        mattermostTeams={props.mattermostTeams}
        numberPrefixes={props.numberPrefixes}
        exampleRecordName={props.exampleRecordName}
        showWhenEmpty={true}
        dataTestId="notification-rule-summary"
      />
      {notAdded.map((workspace: SlackOrganizationWorkspace) => {
        return (
          <RuleWarning
            key={workspace.id}
            dataTestId="notification-rule-slack-workspace-not-added"
            text={translator.translateTemplate(SLACK_WORKSPACE_NOT_ADDED_NOTE, {
              workspace: workspace.name,
              organization: organizationName,
            })}
          />
        );
      })}
      {notJoined.map((team: MattermostConnectionTeam) => {
        return (
          <RuleWarning
            key={team.id}
            dataTestId="notification-rule-mattermost-team-not-joined"
            text={translator.translateTemplate(
              MATTERMOST_TEAM_NOT_JOINED_NOTE,
              { team: team.displayName || team.name || team.id },
            )}
          />
        );
      })}
    </div>
  );
};

// Everything a rule's card refers to by id, loaded once for the whole list.
export interface NotificationRuleCardData
  extends Omit<NotificationRuleWhenProps, "rule" | "users" | "teams">,
    Omit<NotificationRuleThenProps, "rule" | "eventType"> {
  // Incident and alert rules can start a video call; the others cannot.
  canStartVideoCall: boolean;
  videoCallConnections: Array<VideoCallConnection>;
}

/*
 * The ids the card's rows are kept under in a viewer's Customize Columns
 * choices. When, Then and Video Call all read the rule's notificationRule,
 * so each names its own.
 */
export const NOTIFICATION_RULE_CARD_COLUMN_IDS: {
  readonly status: string;
  readonly when: string;
  readonly then: string;
  readonly updates: string;
  readonly videoCall: string;
} = {
  status: "status",
  when: "when",
  then: "then",
  updates: "updates",
  videoCall: "videoCall",
};

/*
 * The fields the Status row reads besides its own (#12939): the table
 * selects them for it (selectMoreFields).
 */
export const NOTIFICATION_RULE_CARD_MORE_FIELDS: {
  brokenReason: true;
} = {
  brokenReason: true,
};

function ruleOf(item: WorkspaceNotificationRule): IncidentNotificationRule {
  return item.notificationRule as IncidentNotificationRule;
}

// The rows of a rule's card, as the rules list's columns.
export function getNotificationRuleCardColumns(
  data: NotificationRuleCardData,
): Columns<WorkspaceNotificationRule> {
  const columns: Columns<WorkspaceNotificationRule> = [
    {
      field: {
        name: true,
      },
      title: "Rule Name",
      type: FieldType.Text,
    },
    {
      field: {
        description: true,
      },
      title: "Rule Description",
      type: FieldType.Text,
      showInListIf: (item: WorkspaceNotificationRule): boolean => {
        return Boolean(item.description?.toString().trim());
      },
    },
    /*
     * A rule whose channel refuses its posts (#12939): since when and what
     * the workspace said, on its card alone. Nothing on any other.
     */
    {
      field: {
        brokenSince: true,
      },
      id: NOTIFICATION_RULE_CARD_COLUMN_IDS.status,
      title: "Status",
      type: FieldType.Element,
      disableSort: true,
      showInListIf: (item: WorkspaceNotificationRule): boolean => {
        return Boolean(item.brokenSince);
      },
      getElement: (item: WorkspaceNotificationRule): ReactElement => {
        return (
          <WorkspaceBrokenStatus
            scope={WorkspaceBrokenScope.RuleChannel}
            workspaceType={item.workspaceType || data.workspaceType}
            brokenSince={item.brokenSince}
            brokenReason={item.brokenReason}
          />
        );
      },
    },
    {
      field: {
        notificationRule: true,
      },
      id: NOTIFICATION_RULE_CARD_COLUMN_IDS.when,
      title: NOTIFICATION_RULE_CONDITIONS_TITLES[data.eventType],
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: WorkspaceNotificationRule): ReactElement => {
        return (
          <NotificationRuleWhen
            rule={ruleOf(item)}
            eventType={data.eventType}
            monitors={data.monitors}
            labels={data.labels}
            alertStates={data.alertStates}
            alertSeverities={data.alertSeverities}
            incidentSeverities={data.incidentSeverities}
            incidentStates={data.incidentStates}
            scheduledMaintenanceStates={data.scheduledMaintenanceStates}
            securityCasePriorities={data.securityCasePriorities}
            securityCaseStatuses={data.securityCaseStatuses}
            serviceLevelObjectives={data.serviceLevelObjectives}
            onCallDutyPolicies={data.onCallDutyPolicies}
            users={data.users}
            teams={data.teams}
            monitorStatus={data.monitorStatus}
            isNamingValues={data.isNamingValues}
          />
        );
      },
    },
    {
      field: {
        notificationRule: true,
      },
      id: NOTIFICATION_RULE_CARD_COLUMN_IDS.then,
      title: RULE_THEN_TITLE,
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: WorkspaceNotificationRule): ReactElement => {
        return (
          <NotificationRuleThen
            rule={ruleOf(item)}
            eventType={data.eventType}
            workspaceType={data.workspaceType}
            users={data.users}
            teams={data.teams}
            onCallSchedules={data.onCallSchedules}
            isNamingValues={data.isNamingValues}
            microsoftTeamsTeams={data.microsoftTeamsTeams}
            microsoftTeamsChats={data.microsoftTeamsChats}
            slackWorkspaces={data.slackWorkspaces}
            slackOrganization={data.slackOrganization}
            mattermostTeams={data.mattermostTeams}
            mattermostConnection={data.mattermostConnection}
            numberPrefixes={data.numberPrefixes}
            exampleRecordName={data.exampleRecordName}
          />
        );
      },
    },
  ];

  /*
   * Which updates the rule posts (its Updates step), for the rules that
   * choose them, on the cards of those that leave some out. Where a new
   * rule does not start on every update - an on-call policy rule starts on
   * Key updates only (#7549) - on every card: a rule saved before, which
   * still posts every update, says so beside the new ones.
   */
  const eventType: NotificationRuleEventType = data.eventType;

  const newRulesPostEveryUpdate: boolean =
    NotificationRuleUpdates.getNewRuleUpdatesToPost(eventType) === undefined;

  if (isUpdatesEventType(eventType)) {
    columns.push({
      field: {
        notificationRule: true,
      },
      id: NOTIFICATION_RULE_CARD_COLUMN_IDS.updates,
      // The rule form's step of the same name: the card translates it.
      title: "Updates",
      type: FieldType.Element,
      disableSort: true,
      showInListIf: (item: WorkspaceNotificationRule): boolean => {
        const rule: IncidentNotificationRule = ruleOf(item);

        return (
          !newRulesPostEveryUpdate ||
          NotificationRuleUpdates.getChoice({
            rule: rule,
            eventType: eventType,
          }) !== NotificationRuleUpdatesChoice.EveryUpdate ||
          (NotificationRuleUpdates.canPostUpdatesInThread(eventType) &&
            NotificationRuleUpdates.isPostingUpdatesInThread(rule) &&
            rule?.shouldPostToExistingChannel === true)
        );
      },
      getElement: (item: WorkspaceNotificationRule): ReactElement => {
        return (
          <UpdatesRuleSummary
            rule={ruleOf(item)}
            eventType={eventType}
            workspaceType={item.workspaceType || data.workspaceType}
          />
        );
      },
    });
  }

  if (data.canStartVideoCall) {
    columns.push({
      field: {
        notificationRule: true,
      },
      id: NOTIFICATION_RULE_CARD_COLUMN_IDS.videoCall,
      title: "Video Call",
      type: FieldType.Element,
      disableSort: true,
      showInListIf: (item: WorkspaceNotificationRule): boolean => {
        return ruleOf(item)?.shouldStartVideoCall === true;
      },
      getElement: (item: WorkspaceNotificationRule): ReactElement => {
        return (
          <VideoCallRuleSummary
            rule={ruleOf(item)}
            connections={data.videoCallConnections}
          />
        );
      },
    });
  }

  return columns;
}
