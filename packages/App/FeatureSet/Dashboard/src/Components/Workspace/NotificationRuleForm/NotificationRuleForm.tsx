import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import SecurityCasePriority from "Common/Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import IncidentNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/IncidentNotificationRule";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import NotificationRuleInvites, {
  NotificationRuleInvitee,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleInvites";
import { canChooseDescription } from "Common/Types/Workspace/NotificationRules/NotificationRuleDescription";
import NotificationRuleUpdates from "Common/Types/Workspace/NotificationRules/NotificationRuleUpdates";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import BasicForm from "Common/UI/Components/Forms/BasicForm";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useId,
  useRef,
} from "react";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { isFilterConditionNeeded } from "Common/Types/Filter/FilterConditionUtil";
import NotificationRuleConditions from "./NotificationRuleConditions";
import AdditionalTeamsChannelsField from "./AdditionalTeamsChannelsField";
import NotificationRuleCondition from "Common/Types/Workspace/NotificationRules/NotificationRuleCondition";
import Field, {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import BaseNotificationRule, {
  ExistingTeamChannels,
} from "Common/Types/Workspace/NotificationRules/BaseNotificationRule";
import AlertNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/AlertNotificationRule";
import ScheduledMaintenanceNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/ScheduledMaintenanceNotificationRule";
import MonitorNotificationRule from "Common/Types/Workspace/NotificationRules/NotificationRuleTypes/MonitorNotificationRule";
import {
  MattermostConnectionTeam,
  MicrosoftTeamsChat,
  MicrosoftTeamsTeam,
  SlackOrganizationWorkspace,
} from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import { WorkspaceChannelNumberPrefixes } from "Common/Utils/Workspace/WorkspaceChannelName";
import WorkspaceChannelTopicSetting, {
  WorkspaceChannelTopicEventType,
} from "Common/Utils/Workspace/WorkspaceChannelTopicSetting";
import {
  CHANNEL_NAME_PREFIX_DESCRIPTIONS,
  ChannelNamePreview,
} from "./ChannelNamePreview";
import {
  ADDITIONAL_TEAMS_DESCRIPTION,
  ADDITIONAL_TEAMS_TITLE,
  ALSO_INVITE_BUTTON_TEXT,
  ALSO_INVITE_DESCRIPTION,
  ALSO_INVITE_EMPTY_TEXT,
  ALSO_INVITE_SEARCH_PLACEHOLDER,
  ALSO_INVITE_TITLE,
  ARCHIVE_CHANNEL_TITLES,
  CHATS_DESCRIPTION,
  CHATS_PLACEHOLDER,
  CHATS_TITLE,
  CREATE_CHANNEL_DESCRIPTIONS,
  CREATE_CHANNEL_TITLES,
  EXISTING_CHANNEL_NAMES_DESCRIPTIONS,
  EXISTING_CHANNEL_NAMES_TITLE,
  EXISTING_CHANNELS_MATTERMOST_TEAM_DESCRIPTION,
  EXISTING_CHANNELS_SLACK_WORKSPACE_DESCRIPTION,
  EXISTING_CHANNELS_TEAM_DESCRIPTION,
  INCIDENT_ROLES_DESCRIPTION,
  INCIDENT_ROLES_TITLE,
  KEEP_TOPIC_DESCRIPTIONS,
  KEEP_TOPIC_TITLES,
  MENTION_ON_CALL_BUTTON_TEXT,
  MENTION_ON_CALL_DESCRIPTION,
  MENTION_ON_CALL_EMPTY_TEXT,
  MENTION_ON_CALL_SEARCH_PLACEHOLDER,
  MENTION_ON_CALL_TITLE,
  getMattermostTeamOptions,
  getRuleTeamsNotJoined,
  MATTERMOST_TEAM_PLACEHOLDER,
  MATTERMOST_TEAM_TITLE,
  MattermostRuleTeams,
  NEW_CHANNEL_MATTERMOST_TEAM_DESCRIPTION,
  NEW_CHANNEL_SLACK_WORKSPACE_DESCRIPTION,
  NEW_CHANNEL_TEAM_DESCRIPTION,
  NO_CHATS_DESCRIPTION,
  NOTIFICATION_RULE_CONDITIONS_DESCRIPTIONS,
  ON_CALL_RESPONDERS_DESCRIPTION,
  ON_CALL_RESPONDERS_TITLE,
  OWNERS_TITLE,
  POST_TO_CHATS_DESCRIPTION,
  POST_TO_CHATS_TITLE,
  POST_TO_EXISTING_CHANNELS_DESCRIPTION,
  POST_TO_EXISTING_CHANNELS_TITLE,
  RULE_SUMMARY_TITLE,
  getRuleWorkspacesNotAdded,
  SLACK_WORKSPACE_NOT_ADDED_OPTION,
  SLACK_WORKSPACE_PLACEHOLDER,
  SLACK_WORKSPACE_TITLE,
  SlackRuleWorkspaces,
  TEAM_PLACEHOLDER,
  TEAM_TITLE,
  WHO_JOINS_SECTION_DESCRIPTIONS,
  WHO_JOINS_SECTION_TITLE,
} from "./NotificationRuleCopy";
import NotificationRuleDescriptionForm from "./NotificationRuleDescriptionForm";
import NotificationRuleSummary from "./NotificationRuleSummary";
import { RuleInvitees, useRuleInvitees } from "../WorkspaceRuleHeldRecords";
import {
  canRuleCreateChannel,
  ChannelRecordEventType,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleOwnChannel";

/*
 * Which half of a rule this form edits. The rule wizard asks the two on
 * separate steps: Conditions (when the rule fires) and Destination (where
 * it posts). They were one step that could show a dozen fields.
 */
export enum NotificationRuleFormPart {
  Conditions = "Conditions",
  Destination = "Destination",
}

/*
 * The form key the Destination step is registered under. It edits the
 * rule's notificationRule column, which the Conditions step already holds,
 * so it needs a key of its own; it is form-only and never sent.
 */
export const NOTIFICATION_RULE_DESTINATION_FIELD_KEY: string =
  "notificationRuleDestination";

/*
 * The people picker's own key in the Destination half: form-only, never
 * written to the rule. The picks are kept in the rule's
 * inviteUsersToNewChannel and inviteTeamsToNewChannel, as the two dropdowns
 * that asked before it kept them, and its on-call schedules in
 * inviteOnCallSchedulesToNewChannel.
 */
export const ALSO_INVITE_FIELD_KEY: string = "alsoInviteToNewChannel";

// The rule's on-call schedules in a key of the rule's own.
const ON_CALL_SCHEDULES_VALUE_KEY: string = "inviteOnCallSchedulesToNewChannel";

// Teams says who sees a channel: the note in place of who joins it.
export const TEAMS_WHO_JOINS_NOTE_FIELD_KEY: string = "teamsWhoJoinsNote";

/*
 * Microsoft Teams' schedule picker's own key: form-only, as the Slack
 * picker's is. Its picks are the rule's inviteOnCallSchedulesToNewChannel.
 */
export const MENTION_ON_CALL_FIELD_KEY: string = "mentionOnCallInNewChannel";

// What the Destination half never hands up: the keys that only draw it.
const DESTINATION_FORM_ONLY_KEYS: ReadonlyArray<string> = [
  ALSO_INVITE_FIELD_KEY,
  TEAMS_WHO_JOINS_NOTE_FIELD_KEY,
  MENTION_ON_CALL_FIELD_KEY,
];

export interface ComponentProps {
  part: NotificationRuleFormPart;
  value?: undefined | IncidentNotificationRule;
  onChange?: undefined | ((value: IncidentNotificationRule) => void);
  eventType: NotificationRuleEventType;
  /*
   * The short lists a condition picks from whole. Its monitors, labels,
   * SLOs and policies are searched on the server, and the ones it holds
   * read by their ids (RecordConditionPicker, #10646, #10689).
   */
  alertStates: Array<AlertState>;
  alertSeverities: Array<AlertSeverity>;
  incidentSeverities: Array<IncidentSeverity>;
  incidentStates: Array<IncidentState>;
  scheduledMaintenanceStates: Array<ScheduledMaintenanceState>;
  // A security case rule's: the project's own case priorities and statuses.
  securityCasePriorities?: Array<SecurityCasePriority> | undefined;
  securityCaseStatuses?: Array<SecurityCaseStatus> | undefined;
  monitorStatus: Array<MonitorStatus>;
  workspaceType: WorkspaceType;
  /*
   * The teams, people and schedules the page has named already - those its
   * shown rules hold - for the summary to name who joins the channel. Any
   * other the rule holds is read by its id (useRuleInvitees, #10689).
   */
  teams?: Array<Team> | undefined;
  microsoftTeamsTeams?: Array<MicrosoftTeamsTeam>;
  microsoftTeamsChats?: Array<MicrosoftTeamsChat>;
  /*
   * Slack installed for a whole Enterprise organization: the workspaces
   * OneUptime was added to. With two or more, a rule picks the workspace of
   * its channels (SlackOrganization).
   */
  slackWorkspaces?: Array<SlackOrganizationWorkspace> | undefined;
  /*
   * The same organization, with the workspaces OneUptime was removed from:
   * a rule that still picks one shows its pick - so it can be changed -
   * whatever the workspaces left to pick from. Undefined for any other
   * connection.
   */
  slackOrganization?: SlackRuleWorkspaces | undefined;
  /*
   * Mattermost: the teams of the server the project's bot is a member of,
   * the default first. With two or more, a rule picks the team of its
   * channels (MattermostTeams).
   */
  mattermostTeams?: Array<MattermostConnectionTeam> | undefined;
  /*
   * The same connection, with the teams the bot was taken out of: a rule
   * that still names one shows its pick - so it can be changed - whatever
   * the teams left to pick from. Undefined for any other connection.
   */
  mattermostConnection?: MattermostRuleTeams | undefined;
  users?: Array<User> | undefined;
  // The schedules whose on-call person joins, as `teams` above.
  onCallSchedules?: Array<OnCallDutyPolicySchedule> | undefined;
  /*
   * The project's number prefixes and a monitor's or on-call policy's name,
   * for the preview of the name of the channel the rule creates.
   */
  numberPrefixes?: WorkspaceChannelNumberPrefixes | undefined;
  exampleRecordName?: string | undefined;
  error?: string | undefined;
}

type NotificationRulesType =
  | IncidentNotificationRule
  | AlertNotificationRule
  | ScheduledMaintenanceNotificationRule
  | MonitorNotificationRule;

type CreateNewChannelNotificationRuleType =
  | IncidentNotificationRule
  | AlertNotificationRule
  | ScheduledMaintenanceNotificationRule;

// Whether the rule creates a channel for each record, as the form holds it now.
const createsChannel: (
  formValue: FormValues<NotificationRulesType>,
) => boolean = (formValue: FormValues<NotificationRulesType>): boolean => {
  return Boolean(
    (formValue as CreateNewChannelNotificationRuleType).shouldCreateNewChannel,
  );
};

/*
 * The rule as the Destination half shows it: a rule that does not say
 * whether it invites the people given an incident role shows - and, once
 * changed, saves - the value it acts on (NotificationRuleInvites), so the
 * box is ticked exactly when the rule adds the Incident Commander.
 */
export const getDestinationValues: (data: {
  rule: IncidentNotificationRule | undefined;
  eventType: NotificationRuleEventType;
}) => IncidentNotificationRule | undefined = (data: {
  rule: IncidentNotificationRule | undefined;
  eventType: NotificationRuleEventType;
}): IncidentNotificationRule | undefined => {
  if (!data.rule) {
    return data.rule;
  }

  return NotificationRuleInvites.withSwitchesAsTheyAct({
    rule: data.rule,
    eventType: data.eventType,
  });
};

// The Destination half's values as the rule saves them: without its own keys.
export const withoutDestinationFormKeys: (
  value: IncidentNotificationRule,
) => IncidentNotificationRule = (
  value: IncidentNotificationRule,
): IncidentNotificationRule => {
  const rule: Record<string, unknown> = { ...value };

  for (const key of DESTINATION_FORM_ONLY_KEYS) {
    delete rule[key];
  }

  return rule as unknown as IncidentNotificationRule;
};

const NotificationRuleForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // The rule as it is on this render, for handlers drawn on an earlier one.
  const latestValue: MutableRefObject<IncidentNotificationRule | undefined> =
    useRef<IncidentNotificationRule | undefined>(props.value);
  latestValue.current = props.value;

  // The channel name preview, which describes the Channel Name Prefix field.
  const channelNamePreviewId: string = useId();

  const isTeams: boolean = props.workspaceType === WorkspaceType.MicrosoftTeams;

  /*
   * The kind of record, when a rule for it can create a channel of its own.
   * A security case rule cannot (NotificationRuleOwnChannel): it only posts.
   */
  const channelEventType: ChannelRecordEventType | null = canRuleCreateChannel(
    props.eventType,
  )
    ? props.eventType
    : null;

  /*
   * When the rule fires: its conditions, then - once there are two to
   * combine - whether all of them must be met or any one is enough
   * (isFilterConditionNeeded). With one condition, All and Any fire on the
   * same events: the rule's conditions step refuses a condition without an
   * operator, the only kind the matcher (WorkspaceNotificationRuleUtil)
   * reads differently under the two. Hidden, the choice keeps what the rule
   * holds - All for a new rule (WorkspaceNotificationRulesTable) - and the
   * rule is saved with it, so it fires exactly as it would have.
   */
  const conditionFields: Array<Field<NotificationRulesType>> = [
    {
      field: {
        filters: true,
      },
      title: "Conditions",
      fieldType: FormFieldSchemaType.CustomComponent,
      required: false,
      // The step's own field names it already ("Which incidents").
      customElementDrawsOwnLabel: true,
      getCustomElement: () => {
        return (
          <NotificationRuleConditions
            eventType={props.eventType}
            alertStates={props.alertStates}
            alertSeverities={props.alertSeverities}
            incidentSeverities={props.incidentSeverities}
            incidentStates={props.incidentStates}
            scheduledMaintenanceStates={props.scheduledMaintenanceStates}
            securityCasePriorities={props.securityCasePriorities}
            securityCaseStatuses={props.securityCaseStatuses}
            // Teams known already, among an owners condition's picks.
            teams={props.teams}
            monitorStatus={props.monitorStatus}
            // "And" or "Or" between the conditions, as Match Condition says.
            filterCondition={props.value?.filterCondition}
            // When they are checked, over the conditions once there are some.
            conditionsDescription={
              NOTIFICATION_RULE_CONDITIONS_DESCRIPTIONS[props.eventType]
            }
            onChange={(value: Array<NotificationRuleCondition>) => {
              if (props.onChange) {
                /*
                 * Onto the rule as it is now, not as it was when this
                 * element was drawn: BasicForm keeps its fields - and this
                 * closure - a render behind, so a condition removed right
                 * after Any was picked handed the old match condition back.
                 */
                props.onChange({
                  ...latestValue.current!,
                  filters: value,
                });
              }
            }}
            value={props.value?.filters || []}
          />
        );
      },
    },
    {
      field: {
        filterCondition: true,
      },
      title: "Match Condition",
      description: "Should all conditions match, or just any one of them?",
      fieldType: FormFieldSchemaType.RadioButton,
      required: true,
      radioButtonOptions: [
        {
          title: "All",
          value: FilterCondition.All,
        },
        {
          title: "Any",
          value: FilterCondition.Any,
        },
      ],
      showIf: (formValue: FormValues<NotificationRulesType>): boolean => {
        return isFilterConditionNeeded(formValue.filters);
      },
    },
  ];

  /*
   * The workspaces this rule picks that OneUptime is no longer added to:
   * still offered, said to be so, so the pick shows as it is and can be
   * changed - the rule posts nowhere else instead. Once offered, kept while
   * the form is open: changing the pick does not take the picker away from
   * under the person changing it.
   */
  const workspacesNotAddedOffered: MutableRefObject<
    Array<SlackOrganizationWorkspace>
  > = useRef<Array<SlackOrganizationWorkspace>>([]);

  for (const workspace of getRuleWorkspacesNotAdded({
    rule: props.value,
    workspaceType: props.workspaceType,
    organization: props.slackOrganization,
  })) {
    if (
      !workspacesNotAddedOffered.current.some(
        (offered: SlackOrganizationWorkspace): boolean => {
          return offered.id === workspace.id;
        },
      )
    ) {
      workspacesNotAddedOffered.current = [
        ...workspacesNotAddedOffered.current,
        workspace,
      ];
    }
  }

  const workspacesNotAdded: Array<SlackOrganizationWorkspace> =
    workspacesNotAddedOffered.current;

  /*
   * Slack installed for a whole Enterprise organization and added to two or
   * more of its workspaces - or with a pick OneUptime is no longer added
   * to: a rule says which workspace its channels are in, or leaves it to
   * the default one.
   */
  const isSlackOrganization: boolean =
    props.workspaceType === WorkspaceType.Slack &&
    ((props.slackWorkspaces || []).length > 1 || workspacesNotAdded.length > 0);

  /*
   * The Mattermost teams this rule names that the project's bot is no
   * longer a member of: still offered, said to be so, as Slack's workspaces
   * above - kept while the form is open.
   */
  const teamsNotJoinedOffered: MutableRefObject<
    Array<MattermostConnectionTeam>
  > = useRef<Array<MattermostConnectionTeam>>([]);

  for (const team of getRuleTeamsNotJoined({
    rule: props.value,
    workspaceType: props.workspaceType,
    connection: props.mattermostConnection,
  })) {
    if (
      !teamsNotJoinedOffered.current.some(
        (offered: MattermostConnectionTeam): boolean => {
          return offered.id === team.id;
        },
      )
    ) {
      teamsNotJoinedOffered.current = [...teamsNotJoinedOffered.current, team];
    }
  }

  const teamsNotJoined: Array<MattermostConnectionTeam> =
    teamsNotJoinedOffered.current;

  /*
   * Mattermost, whose bot is a member of two or more teams of the server -
   * or with a pick of a team the bot was taken out of: a rule says which
   * team its channels are in, or leaves it to the default one.
   */
  const isMattermostTeams: boolean =
    props.workspaceType === WorkspaceType.Mattermost &&
    ((props.mattermostTeams || []).length > 1 || teamsNotJoined.length > 0);

  /*
   * Where the rule's channels are: a Microsoft Teams team, a Slack
   * workspace, or a Mattermost team.
   */
  const hasPlacePicker: boolean =
    isTeams || isSlackOrganization || isMattermostTeams;

  const teamOptions: Array<{ label: string; value: string }> = isTeams
    ? (props.microsoftTeamsTeams || []).map((team: MicrosoftTeamsTeam) => {
        return {
          label: team.name,
          value: team.id,
        };
      })
    : isSlackOrganization
      ? [
          ...(props.slackWorkspaces || []).map(
            (workspace: SlackOrganizationWorkspace) => {
              return {
                label: workspace.name,
                value: workspace.id,
              };
            },
          ),
          ...workspacesNotAdded.map((workspace: SlackOrganizationWorkspace) => {
            return {
              label: translator.translateTemplate(
                SLACK_WORKSPACE_NOT_ADDED_OPTION,
                { workspace: workspace.name },
              ),
              value: workspace.id,
            };
          }),
        ]
      : isMattermostTeams
        ? getMattermostTeamOptions({
            connection: props.mattermostConnection,
            teams: props.mattermostTeams || [],
            notJoined: teamsNotJoined,
            translator: translator,
          })
        : [];

  // What the picker of the place is called, and what it says.
  const placeTitle: string = isTeams
    ? TEAM_TITLE
    : isMattermostTeams
      ? MATTERMOST_TEAM_TITLE
      : SLACK_WORKSPACE_TITLE;

  const placePlaceholder: string = isTeams
    ? TEAM_PLACEHOLDER
    : isMattermostTeams
      ? MATTERMOST_TEAM_PLACEHOLDER
      : SLACK_WORKSPACE_PLACEHOLDER;

  const existingChannelsPlaceDescription: string = isTeams
    ? EXISTING_CHANNELS_TEAM_DESCRIPTION
    : isMattermostTeams
      ? EXISTING_CHANNELS_MATTERMOST_TEAM_DESCRIPTION
      : EXISTING_CHANNELS_SLACK_WORKSPACE_DESCRIPTION;

  const newChannelPlaceDescription: string = isTeams
    ? NEW_CHANNEL_TEAM_DESCRIPTION
    : isMattermostTeams
      ? NEW_CHANNEL_MATTERMOST_TEAM_DESCRIPTION
      : NEW_CHANNEL_SLACK_WORKSPACE_DESCRIPTION;

  /*
   * Where it posts, and the channel it creates. Posting to channels people
   * already have comes first: the one switch most rules need. A channel of
   * the record's own follows, with who joins it - the people the record
   * has, as they join it - and, folded, the prefix of its name. A rule that
   * only posts (a security case's) asks where it posts and nothing more.
   */
  let destinationFields: Array<Field<NotificationRulesType>> = [
    {
      field: {
        shouldPostToExistingChannel: true,
      },
      title: POST_TO_EXISTING_CHANNELS_TITLE,
      description: POST_TO_EXISTING_CHANNELS_DESCRIPTION,
      fieldType: FormFieldSchemaType.Toggle,
      required: false,
    },
    {
      field: {
        existingTeam: true,
      },
      title: placeTitle,
      description: existingChannelsPlaceDescription,
      fieldType: FormFieldSchemaType.Dropdown,
      placeholder: placePlaceholder,
      /*
       * A Slack organization's rule may leave it to the default workspace,
       * and a Mattermost rule to the default team.
       */
      required: isTeams,
      showIf: (formValue: FormValues<BaseNotificationRule>) => {
        return Boolean(formValue.shouldPostToExistingChannel) && hasPlacePicker;
      },
      dropdownOptions: teamOptions,
    },
    {
      field: {
        existingChannelNames: true,
      },
      title: EXISTING_CHANNEL_NAMES_TITLE,
      description: EXISTING_CHANNEL_NAMES_DESCRIPTIONS[props.workspaceType],
      fieldType: FormFieldSchemaType.Text,
      placeholder: isTeams ? "Incidents, General" : "#incidents, #ops",
      required: true,
      showIf: (formValue: FormValues<BaseNotificationRule>) => {
        return Boolean(formValue.shouldPostToExistingChannel) || false;
      },
    },
    ...(isTeams
      ? [
          {
            field: {
              additionalExistingTeamChannels: true,
            },
            title: ADDITIONAL_TEAMS_TITLE,
            description: ADDITIONAL_TEAMS_DESCRIPTION,
            fieldType: FormFieldSchemaType.CustomComponent,
            required: false,
            hideOptionalLabel: true,
            showIf: (formValue: FormValues<BaseNotificationRule>) => {
              return Boolean(formValue.shouldPostToExistingChannel);
            },
            getCustomElement: (
              value: FormValues<NotificationRulesType>,
              elementProps: CustomElementProps,
            ): ReactElement => {
              const additionalRows: Array<ExistingTeamChannels> = Array.isArray(
                (value as BaseNotificationRule)?.additionalExistingTeamChannels,
              )
                ? (value as BaseNotificationRule)
                    .additionalExistingTeamChannels!
                : [];

              return (
                <AdditionalTeamsChannelsField
                  value={additionalRows}
                  teamOptions={teamOptions}
                  onChange={(nextRows: Array<ExistingTeamChannels>) => {
                    elementProps.onChange?.(nextRows);
                  }}
                />
              );
            },
          },
        ]
      : []),
  ];

  // Chats are a Microsoft Teams only destination.
  if (isTeams) {
    const hasConnectedChats: boolean =
      (props.microsoftTeamsChats || []).length > 0;

    destinationFields = destinationFields.concat([
      {
        field: {
          shouldPostToExistingChat: true,
        },
        title: POST_TO_CHATS_TITLE,
        description: POST_TO_CHATS_DESCRIPTION,
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
      },
      {
        field: {
          existingChatIds: true,
        },
        title: CHATS_TITLE,
        description: hasConnectedChats
          ? CHATS_DESCRIPTION
          : NO_CHATS_DESCRIPTION,
        fieldType: FormFieldSchemaType.MultiSelectDropdown,
        placeholder: CHATS_PLACEHOLDER,
        required: true,
        showIf: (formValue: FormValues<BaseNotificationRule>) => {
          return Boolean(formValue.shouldPostToExistingChat);
        },
        dropdownOptions: (props.microsoftTeamsChats || []).map(
          (chat: MicrosoftTeamsChat) => {
            return {
              label:
                chat.chatType === "personal"
                  ? translator.translateTemplate("{{chat}} (1:1 chat)", {
                      chat: chat.name,
                    })
                  : chat.name,
              // The chat's name, its tag already in the reader's words.
              isUserContent: true,
              value: chat.id,
            };
          },
        ),
      },
    ]);
  }

  /*
   * Who joins the channel, for a workspace that adds people one by one
   * (Slack): the kinds of people this kind of record has, ticked for a new
   * rule, then anybody the rule names - people, teams, and on-call
   * schedules, whose on-call person joins when the channel is created. Each
   * kind joins as it joins the record - the commander when assigned, the
   * person paged when paged - not only when the channel is created.
   */
  const inviteeFields: Record<
    NotificationRuleInvitee,
    Field<NotificationRulesType>
  > = {
    [NotificationRuleInvitee.OnCallResponders]: {
      field: {
        shouldAutomaticallyInviteOnCallUsersToNewChannel: true,
      } as never,
      title: ON_CALL_RESPONDERS_TITLE,
      description: ON_CALL_RESPONDERS_DESCRIPTION,
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      dataTestId: "who-joins-on-call-responders",
    },
    [NotificationRuleInvitee.IncidentRoles]: {
      field: {
        shouldInviteIncidentRolesToNewChannel: true,
      } as never,
      title: INCIDENT_ROLES_TITLE,
      description: INCIDENT_ROLES_DESCRIPTION,
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      dataTestId: "who-joins-incident-roles",
    },
    [NotificationRuleInvitee.Owners]: {
      field: {
        shouldInviteOwnersToNewChannel: true,
      } as never,
      title: OWNERS_TITLE,
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      dataTestId: "who-joins-owners",
    },
  };

  /*
   * Microsoft Teams: the same section as the other workspaces', with what
   * Teams does in place of the boxes - its heading and its sentence
   * (WHO_JOINS_SECTION_DESCRIPTIONS), as each workspace has its own - and
   * the schedules whose on-call person is @mentioned in the channel: Teams
   * adds nobody to one.
   */
  const whoJoinsFields: Array<Field<NotificationRulesType>> = isTeams
    ? [
        {
          field: {
            [TEAMS_WHO_JOINS_NOTE_FIELD_KEY]: true,
          } as never,
          title: WHO_JOINS_SECTION_TITLE,
          sectionTitle: WHO_JOINS_SECTION_TITLE,
          sectionDescription: (
            <span data-testid="who-joins-teams-note">
              {translator.translateText(
                WHO_JOINS_SECTION_DESCRIPTIONS[props.workspaceType],
              )}
            </span>
          ),
          fieldType: FormFieldSchemaType.CustomComponent,
          // The section says it all: there is nothing to fill in.
          customElementDrawsOwnLabel: true,
          required: false,
          hideOptionalLabel: true,
          showIf: createsChannel,
          getCustomElement: (): ReactElement => {
            return <></>;
          },
        },
        {
          field: {
            [MENTION_ON_CALL_FIELD_KEY]: true,
          } as never,
          title: MENTION_ON_CALL_TITLE,
          description: MENTION_ON_CALL_DESCRIPTION,
          fieldType: FormFieldSchemaType.PeoplePicker,
          required: false,
          dataTestId: "who-joins-mention-on-call",
          showIf: createsChannel,
          peoplePicker: {
            kinds: [
              {
                kind: PeoplePickerKind.OnCallSchedule,
                valueKey: ON_CALL_SCHEDULES_VALUE_KEY,
              },
            ],
            addButtonText: MENTION_ON_CALL_BUTTON_TEXT,
            searchPlaceholder: MENTION_ON_CALL_SEARCH_PLACEHOLDER,
            emptyText: MENTION_ON_CALL_EMPTY_TEXT,
          },
        },
      ]
    : [
        ...NotificationRuleInvites.getInvitees(props.eventType).map(
          (
            invitee: NotificationRuleInvitee,
            index: number,
          ): Field<NotificationRulesType> => {
            return {
              ...inviteeFields[invitee],
              showIf: createsChannel,
              ...(index === 0
                ? {
                    sectionTitle: WHO_JOINS_SECTION_TITLE,
                    sectionDescription:
                      WHO_JOINS_SECTION_DESCRIPTIONS[props.workspaceType],
                  }
                : {}),
            };
          },
        ),
        {
          field: {
            [ALSO_INVITE_FIELD_KEY]: true,
          } as never,
          title: ALSO_INVITE_TITLE,
          description: ALSO_INVITE_DESCRIPTION,
          fieldType: FormFieldSchemaType.PeoplePicker,
          required: false,
          // "Also" says it is optional already.
          hideOptionalLabel: true,
          dataTestId: "who-joins-also-invite",
          showIf: createsChannel,
          peoplePicker: {
            kinds: [
              {
                kind: PeoplePickerKind.User,
                valueKey: "inviteUsersToNewChannel",
              },
              {
                kind: PeoplePickerKind.Team,
                valueKey: "inviteTeamsToNewChannel",
              },
              {
                kind: PeoplePickerKind.OnCallSchedule,
                valueKey: ON_CALL_SCHEDULES_VALUE_KEY,
              },
            ],
            addButtonText: ALSO_INVITE_BUTTON_TEXT,
            searchPlaceholder: ALSO_INVITE_SEARCH_PLACEHOLDER,
            emptyText: ALSO_INVITE_EMPTY_TEXT,
          },
        },
      ];

  // Rarely needed: a prefix in front of the channel's name, and its topic.
  const channelNameSection: FormFieldCollapsibleSection<NotificationRulesType> =
    getAdvancedFormSection<NotificationRulesType>({ id: "channel-name" });

  // The kind of record whose channel keeps its topic here, if it does.
  const keepsTopicEventType: WorkspaceChannelTopicEventType | null =
    WorkspaceChannelTopicSetting.isWorkspaceWithTopic(props.workspaceType) &&
    WorkspaceChannelTopicSetting.isEventTypeWithTopic(props.eventType)
      ? props.eventType
      : null;

  // A channel of the record's own, and who joins it: only where it can have one.
  if (channelEventType) {
    destinationFields = destinationFields.concat([
      {
        field: {
          shouldCreateNewChannel: true,
        },
        title: CREATE_CHANNEL_TITLES[channelEventType],
        description: CREATE_CHANNEL_DESCRIPTIONS[channelEventType],
        fieldType: FormFieldSchemaType.Toggle,
        showHorizontalRuleAbove: true,
        required: false,
      },
      {
        field: {
          teamToCreateChannelIn: true,
        },
        title: placeTitle,
        description: newChannelPlaceDescription,
        fieldType: FormFieldSchemaType.Dropdown,
        placeholder: placePlaceholder,
        required: isTeams,
        showIf: (formValue: FormValues<NotificationRulesType>) => {
          return createsChannel(formValue) && hasPlacePicker;
        },
        dropdownOptions: teamOptions,
      },
      /*
       * Slack only: OneUptime cannot archive a Microsoft Teams channel
       * (MicrosoftTeams.archiveChannels), so the switch would do nothing there.
       */
      {
        field: {
          archiveChannelAutomatically: true,
        },
        title: ARCHIVE_CHANNEL_TITLES[channelEventType],
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
        showIf: (formValue: FormValues<NotificationRulesType>): boolean => {
          return createsChannel(formValue) && !isTeams;
        },
      },
      /*
       * Optional: without a prefix, a channel is named after its record -
       * inc-42 for incident INC-42 - and a prefix goes in front of that name,
       * prod-inc-42. Folded under More fields: most rules need none, and the
       * summary under the step names the channel either way. The preview
       * under the field shows the name as it is typed, worked out as the
       * server names channels (WorkspaceChannelName), and describes the field
       * to a screen reader. The placeholder shows the usual shape of a
       * prefix: a word and a hyphen.
       */
      {
        field: {
          newChannelTemplateName: true,
        },
        title: "Channel Name Prefix",
        showIf: createsChannel,
        required: false,
        description: CHANNEL_NAME_PREFIX_DESCRIPTIONS[channelEventType],
        fieldType: FormFieldSchemaType.Text,
        placeholder: "e.g. prod-",
        disableSpellCheck: true,
        dataTestId: "channel-name-prefix",
        ariaDescribedby: channelNamePreviewId,
        collapsibleSection: channelNameSection,
        getFooterElement: (
          formValue: FormValues<NotificationRulesType>,
        ): ReactElement => {
          return (
            <ChannelNamePreview
              id={channelNamePreviewId}
              workspaceType={props.workspaceType}
              eventType={props.eventType}
              prefix={
                (formValue as CreateNewChannelNotificationRuleType)
                  .newChannelTemplateName
              }
              numberPrefixes={props.numberPrefixes}
              exampleRecordName={props.exampleRecordName}
              dataTestId="channel-name-prefix-preview"
            />
          );
        },
      },
      /*
       * The channel's topic - its header in Mattermost - says where the
       * record stands: severity, state, Incident Commander and title, and
       * changes as they do (WorkspaceChannelTopic, #13788). On for every
       * rule unless turned off here - a rule saved before the switch starts
       * on it (defaultValue), as the server acts on it - so it folds with
       * the prefix under More fields, whose line names it when it is off.
       * Only where the channel shows a topic: never Microsoft Teams
       * (WorkspaceChannelTopicSetting).
       */
      ...(keepsTopicEventType
        ? [
            {
              field: {
                keepChannelTopicUpToDate: true,
              } as never,
              title: KEEP_TOPIC_TITLES[props.workspaceType],
              description: KEEP_TOPIC_DESCRIPTIONS[keepsTopicEventType],
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
              defaultValue: true,
              dataTestId: "keep-channel-topic-up-to-date",
              showIf: createsChannel,
              collapsibleSection: channelNameSection,
            } as Field<NotificationRulesType>,
          ]
        : []),
      /*
       * Who joins the channel, under a heading of its own, last: the fold
       * above it is the channel's, so it sits with the channel's switches,
       * not under who joins.
       */
      ...whoJoinsFields,
    ]);
  }

  const isDestination: boolean =
    props.part === NotificationRuleFormPart.Destination;

  /*
   * Who the rule invites, named for the summary: those the page knows, and
   * any other - one just picked, one past the project's first 10,000 - read
   * by its id (#10689). Only the Destination half has the summary.
   */
  const invitees: RuleInvitees = useRuleInvitees({
    rule: isDestination ? props.value : undefined,
    users: props.users,
    teams: props.teams,
    onCallSchedules: props.onCallSchedules,
  });

  /*
   * How much of a description the messages show is the Updates step's last
   * question; a rule without that step - a monitor's - is asked here.
   */
  const asksForDescription: boolean =
    isDestination &&
    canChooseDescription(props.eventType) &&
    !NotificationRuleUpdates.canChooseUpdates(props.eventType);

  // The Destination half shows a rule as it acts (getDestinationValues).
  const formValue: IncidentNotificationRule | undefined = isDestination
    ? getDestinationValues({ rule: props.value, eventType: props.eventType })
    : props.value;

  return (
    <div>
      <BasicForm
        error={props.error}
        /*
         * Seeded with the rule as well as handed it. BasicForm starts from its
         * initialValues, so without them the form opened empty - a saved
         * rule's switches drawn off - and the first change sent back only
         * what this half holds, dropping the other half: a Destination
         * change made after the Conditions step lost the conditions.
         */
        initialValues={formValue}
        values={formValue}
        onChange={(value: IncidentNotificationRule) => {
          props.onChange?.(
            isDestination ? withoutDestinationFormKeys(value) : value,
          );
        }}
        fields={isDestination ? destinationFields : conditionFields}
        hideSubmitButton={true}
      />
      {asksForDescription ? (
        <div className="mt-6">
          <NotificationRuleDescriptionForm
            value={props.value}
            onChange={(value: IncidentNotificationRule) => {
              props.onChange?.(value);
            }}
          />
        </div>
      ) : (
        <></>
      )}
      {isDestination ? (
        <div
          data-testid="notification-rule-summary-section"
          className="mt-6 rounded-md border border-gray-200 bg-gray-50 px-4 py-3"
        >
          <h4 className="mb-2 text-sm font-semibold text-gray-900">
            {translator.translateText(RULE_SUMMARY_TITLE)}
          </h4>
          <NotificationRuleSummary
            rule={props.value}
            eventType={props.eventType}
            workspaceType={props.workspaceType}
            users={invitees.users}
            teams={invitees.teams}
            onCallSchedules={invitees.onCallSchedules}
            microsoftTeamsTeams={props.microsoftTeamsTeams}
            microsoftTeamsChats={props.microsoftTeamsChats}
            slackWorkspaces={props.slackWorkspaces}
            mattermostTeams={props.mattermostTeams}
            numberPrefixes={props.numberPrefixes}
            exampleRecordName={props.exampleRecordName}
            showWhenEmpty={true}
            dataTestId="notification-rule-summary"
          />
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default NotificationRuleForm;
