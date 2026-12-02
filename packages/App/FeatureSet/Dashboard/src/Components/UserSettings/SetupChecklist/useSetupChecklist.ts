import {
  CalendarFeedProbe,
  CustomFieldProbe,
  DeliverableSettingsProbe,
  IncomingCallProbe,
  OnCallShiftAlertProbe,
  SetupChecklist,
  WorkspaceProbe,
  buildSetupChecklist,
  hasEssentialStepsLeft,
} from "./ChecklistModel";
import { rememberLanding } from "./UserSettingsLanding";
import MyReadiness, {
  parseUserReadiness,
} from "../../OnCallPolicy/Readiness/MyReadiness";
import CalendarFeedAPI from "../../OnCallPolicy/CalendarFeed/CalendarFeedAPI";
import ProjectNotificationChannelsStore, {
  canChangeProjectNotificationChannels,
  getProjectNotificationChannelsSelect,
} from "../../NotificationMethods/ProjectNotificationChannels";
import {
  EnabledProjectChannels,
  getDisabledProjectChannels,
  ProjectNotificationChannel,
  ProjectNotificationChannelColumn,
  readEnabledProjectChannels,
} from "../../NotificationMethods/ProjectNotificationChannelsCopy";
import { FeedStatus } from "../../OnCallPolicy/CalendarFeed/CalendarFeedTypes";
import { PERSONAL_FEED_CURRENT_PATH } from "../../OnCallPolicy/CalendarFeed/CalendarFeedUtil";
import {
  ReadinessMethodWire,
  UserReadinessWire,
  getVerifiedMethods,
} from "../../OnCallPolicy/Readiness/ReadinessTypes";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import { isNotificationChannelOfferedForEvent } from "Common/Types/WhatsApp/WhatsAppEventTemplates";
import ObjectID from "Common/Types/ObjectID";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import Project from "Common/Models/DatabaseModels/Project";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import ProjectUserProfile from "Common/Models/DatabaseModels/ProjectUserProfile";
import TeamMemberCustomField from "Common/Models/DatabaseModels/TeamMemberCustomField";
import UserIncomingCallNumber from "Common/Models/DatabaseModels/UserIncomingCallNumber";
import UserNotificationSetting from "Common/Models/DatabaseModels/UserNotificationSetting";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "Common/Models/DatabaseModels/WorkspaceUserAuthToken";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import React, { useCallback, useEffect, useRef, useState } from "react";

/*
 * Everything the setup checklist needs, loaded in one pass.
 *
 * THE SHAPE OF THE LOAD IS THE POINT. There is exactly one REQUIRED request -
 * the per-user readiness payload - and everything else is a PROBE that is
 * allowed to fail on its own without taking the page with it. That split is
 * deliberate:
 *
 *   - readiness is the whole paging half of the checklist, and there is no
 *     honest way to draw the page without it. If it fails the page says so.
 *   - every other request answers ONE optional row. A reader whose permissions
 *     do not stretch to reading the project's incoming call policies should
 *     still see their notification methods and rules; losing the whole page
 *     over a row they may not even need is a worse outcome than omitting it.
 *
 * So each probe is its own try/catch and reports `isKnown: false` when it
 * fails. The model layer turns an unknown probe into NO step, never into a step
 * claiming the reader has not done something. "We could not check" and "you
 * have not done it" are different statements, and only one of them is a task.
 *
 * WHY NOT ONE ENDPOINT. Readiness already exists, is cached server-side for
 * 60 seconds, and is the same payload the admin readiness surfaces render - so
 * this page and the admin's cannot disagree about whether somebody is
 * reachable. The remaining probes are ordinary model reads, each already
 * permitted to the signed-in user by the same access control that lets them
 * open the page the probe is about. Adding a bespoke aggregate endpoint would
 * have meant a second implementation of readiness' rules on the server, which
 * is precisely the drift this reuses its way out of.
 */

export interface SetupChecklistState {
  isLoading: boolean;
  /** Non-empty only when the REQUIRED readiness read failed. */
  error: string;
  checklist: SetupChecklist | null;
  reload: () => Promise<void>;
}

export interface UseSetupChecklistOptions {
  userId: ObjectID | null;
  projectId: ObjectID | null;
  /*
   * The checklist for this person and project, just read by whoever opened
   * the page: shown at once, and not read again until Recheck.
   */
  initialChecklist?: SetupChecklist | null | undefined;
}

/*
 * Notification Settings' channel columns, paired with the readiness method type
 * that makes each one deliverable, in the page's column order.
 *
 * This pairing is the entire "your settings point at channels that work" check.
 * The settings page will happily turn a switch green for a channel the reader
 * has no address on, and nothing on that page ever says the resulting mail goes
 * nowhere.
 *
 * The page's Custom Channels column is not here: a custom channel is the
 * server's, with no method of the reader's behind it.
 */
export interface SettingChannel {
  column: keyof UserNotificationSetting;
  methodType: string;
  label: string;
  /*
   * Set on the chat workspaces. The page shows their column only while the
   * project has that workspace connected, and a hidden column's switches keep
   * their saved value: nothing the reader can see or change there.
   */
  workspaceType?: WorkspaceType | undefined;
}

export const SETTING_CHANNELS: Array<SettingChannel> = [
  { column: "alertByEmail", methodType: "Email", label: "Email" },
  { column: "alertBySMS", methodType: "SMS", label: "SMS" },
  { column: "alertByCall", methodType: "Call", label: "Call" },
  { column: "alertByPush", methodType: "Push", label: "Push" },
  { column: "alertByWhatsApp", methodType: "WhatsApp", label: "WhatsApp" },
  { column: "alertByTelegram", methodType: "Telegram", label: "Telegram" },
  {
    column: "alertBySlack",
    methodType: "Slack",
    label: "Slack",
    workspaceType: WorkspaceType.Slack,
  },
  {
    column: "alertByMicrosoftTeams",
    methodType: "Microsoft Teams",
    label: "Microsoft Teams",
    workspaceType: WorkspaceType.MicrosoftTeams,
  },
  {
    column: "alertByMattermost",
    methodType: "Mattermost",
    label: "Mattermost",
    workspaceType: WorkspaceType.Mattermost,
  },
  { column: "alertByWebhook", methodType: "Webhook", label: "Webhook" },
];

/*
 * The channels "Your notification settings point at channels that work"
 * names only for an update that reaches the reader no other way: Push.
 *
 * A new member starts with push switched on, beside email, for five updates
 * that a phone is for (a shift about to start or reassigned, and security
 * cases). Held to the rule every other channel is held to, each member who
 * had not registered a phone or a browser for push was told "You switched on
 * Push, but have no verified method there, so those updates are not sent"
 * about switches they never touched, while those updates reached them by
 * email - and their checklist could never be finished. An update switched on
 * for push alone, with no device behind it, still reaches nobody, and is
 * still named.
 */
export const CHANNELS_NAMED_ONLY_WHEN_ALONE: ReadonlyArray<string> = ["Push"];

/*
 * Whether a row's switch for a channel is on, as Notification Settings shows
 * it: a WhatsApp switch on an event WhatsApp cannot send - it has no
 * approved template (Types/WhatsApp/WhatsAppEventTemplates) - is no switch
 * the page offers, sends nothing whatever a method behind it, and is nothing
 * the reader can see or change there (#9715). It counts for nothing here.
 */
export const isSettingSwitchOn: (
  row: UserNotificationSetting,
  channel: SettingChannel,
) => boolean = (
  row: UserNotificationSetting,
  channel: SettingChannel,
): boolean => {
  if (!row[channel.column]) {
    return false;
  }

  return (
    !row.eventType ||
    isNotificationChannelOfferedForEvent({
      channel: channel.column,
      eventType: row.eventType,
    })
  );
};

/*
 * The channels to name in "You switched on ..., but have no verified method
 * there": those the reader switched on for some update (any row) while no
 * usable method of theirs is on that channel, in the settings page's column
 * order. A channel in CHANNELS_NAMED_ONLY_WHEN_ALONE counts only on a row
 * that no other switched-on, usable channel carries. `channels` narrows the
 * channels that can be named; it is every channel when left out.
 */
export const getUndeliverableSettingChannels: (data: {
  rows: Array<UserNotificationSetting>;
  usableMethodTypes: ReadonlySet<string>;
  channels?: ReadonlyArray<SettingChannel> | undefined;
}) => Array<string> = (data: {
  rows: Array<UserNotificationSetting>;
  usableMethodTypes: ReadonlySet<string>;
  channels?: ReadonlyArray<SettingChannel> | undefined;
}): Array<string> => {
  const isCarriedByAnother: (
    row: UserNotificationSetting,
    channel: SettingChannel,
  ) => boolean = (
    row: UserNotificationSetting,
    channel: SettingChannel,
  ): boolean => {
    return SETTING_CHANNELS.some((other: SettingChannel): boolean => {
      return (
        other !== channel &&
        isSettingSwitchOn(row, other) &&
        data.usableMethodTypes.has(other.methodType)
      );
    });
  };

  return (data.channels || SETTING_CHANNELS)
    .filter((channel: SettingChannel): boolean => {
      if (data.usableMethodTypes.has(channel.methodType)) {
        return false;
      }

      return data.rows.some((row: UserNotificationSetting): boolean => {
        if (!isSettingSwitchOn(row, channel)) {
          return false;
        }

        if (CHANNELS_NAMED_ONLY_WHEN_ALONE.includes(channel.methodType)) {
          return !isCarriedByAnother(row, channel);
        }

        return true;
      });
    })
    .map((channel: SettingChannel): string => {
      return channel.label;
    });
};

export interface NotificationSettingProbes {
  onCallShiftAlerts: OnCallShiftAlertProbe;
  deliverableSettings: DeliverableSettingsProbe;
}

// What the project's chat workspaces answered, by workspace.
export type WorkspaceProbes = Partial<Record<WorkspaceType, WorkspaceProbe>>;

type IsChannelOfferedFunction = (
  channel: SettingChannel,
  workspaces: WorkspaceProbes,
) => boolean | null;

/*
 * Whether Notification Settings shows this channel's column here, or null when
 * the workspace's probe could not say.
 */
const isChannelOffered: IsChannelOfferedFunction = (
  channel: SettingChannel,
  workspaces: WorkspaceProbes,
): boolean | null => {
  if (!channel.workspaceType) {
    return true;
  }

  const probe: WorkspaceProbe | undefined = workspaces[channel.workspaceType];

  return probe?.isKnown ? probe.isConnectedForProject : null;
};

/*
 * The two answers Notification Settings gives the checklist, both held to the
 * columns the page shows. A switch left on in a workspace's hidden column
 * reaches nobody and is nothing the reader can see, so it neither counts as
 * hearing about a shift nor gets named as undeliverable.
 *
 * A workspace whose probe failed could be either. When an answer turns on such
 * a column it is reported as unknown, which leaves its step out: "your shift
 * will start without telling you" and a green tick are both claims nobody
 * checked (ChecklistModel). A channel already known to be undeliverable is still
 * named, because that much is true either way.
 */
export const getNotificationSettingProbes: (data: {
  rows: Array<UserNotificationSetting>;
  usableMethodTypes: ReadonlySet<string>;
  workspaces: WorkspaceProbes;
}) => NotificationSettingProbes = (data: {
  rows: Array<UserNotificationSetting>;
  usableMethodTypes: ReadonlySet<string>;
  workspaces: WorkspaceProbes;
}): NotificationSettingProbes => {
  const offered: Array<SettingChannel> = SETTING_CHANNELS.filter(
    (channel: SettingChannel): boolean => {
      return isChannelOffered(channel, data.workspaces) === true;
    },
  );
  const couldNotAsk: Array<SettingChannel> = SETTING_CHANNELS.filter(
    (channel: SettingChannel): boolean => {
      return isChannelOffered(channel, data.workspaces) === null;
    },
  );

  const rosterRow: UserNotificationSetting | undefined = data.rows.find(
    (row: UserNotificationSetting): boolean => {
      return (
        row.eventType ===
        NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER
      );
    },
  );

  const isOnForRoster: (channel: SettingChannel) => boolean = (
    channel: SettingChannel,
  ): boolean => {
    return Boolean(rosterRow && isSettingSwitchOn(rosterRow, channel));
  };

  const hasAnyChannelEnabled: boolean = offered.some(isOnForRoster);

  const undeliverableChannels: Array<string> = getUndeliverableSettingChannels({
    rows: data.rows,
    usableMethodTypes: data.usableMethodTypes,
    channels: offered,
  });

  const hasSwitchItCouldNotJudge: boolean = couldNotAsk.some(
    (channel: SettingChannel): boolean => {
      return (
        !data.usableMethodTypes.has(channel.methodType) &&
        data.rows.some((row: UserNotificationSetting): boolean => {
          return isSettingSwitchOn(row, channel);
        })
      );
    },
  );

  return {
    onCallShiftAlerts: {
      isKnown: hasAnyChannelEnabled || !couldNotAsk.some(isOnForRoster),
      hasAnyChannelEnabled: hasAnyChannelEnabled,
    },
    deliverableSettings: {
      isKnown: undeliverableChannels.length > 0 || !hasSwitchItCouldNotJudge,
      undeliverableChannels: undeliverableChannels,
    },
  };
};

/*
 * The unknown answer for each probe, named once so that a `catch` cannot
 * accidentally invent a more optimistic default than the one intended.
 */
const UNKNOWN_ON_CALL_SHIFT_ALERTS: OnCallShiftAlertProbe = {
  isKnown: false,
  hasAnyChannelEnabled: false,
};

const UNKNOWN_DELIVERABLE_SETTINGS: DeliverableSettingsProbe = {
  isKnown: false,
  undeliverableChannels: [],
};

const UNKNOWN_INCOMING_CALL: IncomingCallProbe = {
  isKnown: false,
  hasPolicyInProject: false,
  hasVerifiedNumber: false,
};

const UNKNOWN_WORKSPACE: WorkspaceProbe = {
  isKnown: false,
  isConnectedForProject: false,
  isConnectedForUser: false,
};

const UNKNOWN_CUSTOM_FIELDS: CustomFieldProbe = {
  isKnown: false,
  fieldCount: 0,
  filledFieldCount: 0,
};

const UNKNOWN_CALENDAR_FEED: CalendarFeedProbe = {
  isKnown: false,
  hasEnabledLink: false,
};

type LoadCalendarFeedFunction = () => Promise<CalendarFeedProbe>;

/*
 * The personal calendar link for the current project. A 404 is an older API
 * without the feature and reads as unknown, so the row is omitted rather than
 * rendered as a task the reader cannot complete.
 */
const loadCalendarFeedProbe: LoadCalendarFeedFunction =
  async (): Promise<CalendarFeedProbe> => {
    const status: FeedStatus | null = await CalendarFeedAPI.getFeedStatus(
      PERSONAL_FEED_CURRENT_PATH,
    );

    if (!status) {
      return UNKNOWN_CALENDAR_FEED;
    }

    return {
      isKnown: true,
      hasEnabledLink: status.exists && status.isEnabled,
    };
  };

/**
 * Which channels this project has switched OFF, as readiness method types.
 *
 * Only the four paid channels can be switched off; Push, Email, the chat
 * workspaces and Webhook are never gated. `isKnown: false` means the project row could not be read, and
 * the deliverability check then falls back to verified-only rather than
 * inventing a switch state - it will under-warn rather than warn about a
 * channel that is actually fine.
 */
interface EnabledChannelsProbe {
  isKnown: boolean;
  disabledMethodTypes: Array<string>;
}

interface ProjectSettingsProbe {
  isKnown: boolean;
  isFallbackEnabled: boolean;
  disabledMethodTypes: Array<string>;
}

type LoadProjectSettingsFunction = (
  projectId: ObjectID,
) => Promise<ProjectSettingsProbe>;

/*
 * The four channel switches all default to FALSE on a Project, which is why
 * this read is worth making at all: in a project that has never turned SMS on,
 * a responder whose only verified method is SMS is unreachable, and both the
 * headline and the deliverability row have to say so.
 *
 * Which column is which channel is the shared definition
 * (NotificationMethods/ProjectNotificationChannelsCopy) that the method lists,
 * their off panels and the project's Notification Channels card read, so
 * this page and those cannot disagree about what is off. Its channel names
 * are the readiness method types. The fallback flag rides along in the same
 * read, and what was read is handed to the lists' store, so the Notification
 * Methods page this checklist links to opens on the same answer.
 */
const loadProjectSettings: LoadProjectSettingsFunction = async (
  projectId: ObjectID,
): Promise<ProjectSettingsProbe> => {
  try {
    const project: Project | null = await ModelAPI.getItem<Project>({
      modelType: Project,
      id: projectId,
      select: {
        disableOnCallNotificationFallback: true,
        ...getProjectNotificationChannelsSelect(),
      },
    });

    /*
     * A missing row reads as every switch at its default (off), as it did
     * before the read was shared; only a row that came back is remembered
     * for the lists.
     */
    const enabled: EnabledProjectChannels = readEnabledProjectChannels(
      (project || {}) as Partial<
        Record<ProjectNotificationChannelColumn, unknown>
      >,
    );

    if (project) {
      ProjectNotificationChannelsStore.record(projectId, enabled);
    }

    return {
      isKnown: true,
      isFallbackEnabled: !project?.disableOnCallNotificationFallback,
      disabledMethodTypes: getDisabledProjectChannels(enabled).map(
        (channel: ProjectNotificationChannel): string => {
          return channel;
        },
      ),
    };
  } catch {
    return {
      isKnown: false,
      isFallbackEnabled: true,
      disabledMethodTypes: [],
    };
  }
};

type LoadNotificationSettingRowsFunction = (params: {
  projectId: ObjectID;
  userId: ObjectID;
}) => Promise<Array<UserNotificationSetting>>;

/*
 * One read serving two steps. The rows are small, there are at most a few dozen
 * of them, and both questions are answered by looking at the same columns - so
 * splitting this into two requests would double the cost to ask the same table
 * the same thing twice.
 */
const loadNotificationSettingRows: LoadNotificationSettingRowsFunction =
  async (params: {
    projectId: ObjectID;
    userId: ObjectID;
  }): Promise<Array<UserNotificationSetting>> => {
    const result: ListResult<UserNotificationSetting> =
      await ModelAPI.getList<UserNotificationSetting>({
        modelType: UserNotificationSetting,
        query: {
          projectId: params.projectId,
          userId: params.userId,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        select: {
          eventType: true,
          alertByEmail: true,
          alertBySMS: true,
          alertByCall: true,
          alertByPush: true,
          alertByWhatsApp: true,
          alertByTelegram: true,
          alertBySlack: true,
          alertByMicrosoftTeams: true,
          alertByMattermost: true,
          alertByWebhook: true,
        },
        sort: {},
      });

    return result.data;
  };

type GetUsableMethodTypesFunction = (params: {
  readiness: UserReadinessWire;
  enabledChannels: EnabledChannelsProbe;
}) => Set<string>;

/*
 * A channel counts as deliverable only when the reader has a method on it
 * that is BOTH verified AND on a channel this project has switched on -
 * which is exactly the server's own definition of a usable method
 * (OnCallReadinessService.buildUserReadiness).
 *
 * Both halves matter, and each was a way to get this wrong. An address the
 * reader typed but never confirmed is the case this step exists to surface,
 * so an unverified row must not satisfy it. And readiness deliberately
 * reports a method on a project-disabled channel as `isVerified: true` -
 * the verification really did happen - so filtering on verified alone would
 * score a switched-off channel as working and print a false all-clear to
 * the one person who most needs the warning.
 */
const getUsableMethodTypes: GetUsableMethodTypesFunction = (params: {
  readiness: UserReadinessWire;
  enabledChannels: EnabledChannelsProbe;
}): Set<string> => {
  return new Set<string>(
    getVerifiedMethods(params.readiness)
      .filter((method: ReadinessMethodWire): boolean => {
        return params.enabledChannels.isKnown
          ? !params.enabledChannels.disabledMethodTypes.includes(
              method.methodType,
            )
          : true;
      })
      .map((method: ReadinessMethodWire): string => {
        return method.methodType;
      }),
  );
};

type LoadIncomingCallFunction = (params: {
  projectId: ObjectID;
  userId: ObjectID;
}) => Promise<IncomingCallProbe>;

const loadIncomingCallProbe: LoadIncomingCallFunction = async (params: {
  projectId: ObjectID;
  userId: ObjectID;
}): Promise<IncomingCallProbe> => {
  const policyCount: number = await ModelAPI.count<IncomingCallPolicy>({
    modelType: IncomingCallPolicy,
    query: {
      projectId: params.projectId,
    },
  });

  /*
   * The reader's own number is only worth asking about when this project
   * routes inbound calls at all, and skipping the second read when it does not
   * keeps the common case to one request.
   */
  if (policyCount === 0) {
    return {
      isKnown: true,
      hasPolicyInProject: false,
      hasVerifiedNumber: false,
    };
  }

  const verifiedNumberCount: number =
    await ModelAPI.count<UserIncomingCallNumber>({
      modelType: UserIncomingCallNumber,
      query: {
        projectId: params.projectId,
        userId: params.userId,
        isVerified: true,
      },
    });

  if (verifiedNumberCount > 0) {
    return {
      isKnown: true,
      hasPolicyInProject: true,
      hasVerifiedNumber: true,
    };
  }

  /*
   * Incoming call routing also falls back to an already-verified Call
   * notification phone number for this user in this project (issue #11675).
   */
  const verifiedCallCount: number = await ModelAPI.count<UserCall>({
    modelType: UserCall,
    query: {
      projectId: params.projectId,
      userId: params.userId,
      isVerified: true,
    },
  });

  return {
    isKnown: true,
    hasPolicyInProject: true,
    hasVerifiedNumber: verifiedCallCount > 0,
  };
};

type LoadWorkspaceFunction = (params: {
  projectId: ObjectID;
  userId: ObjectID;
  workspaceType: WorkspaceType;
}) => Promise<WorkspaceProbe>;

const loadWorkspaceProbe: LoadWorkspaceFunction = async (params: {
  projectId: ObjectID;
  userId: ObjectID;
  workspaceType: WorkspaceType;
}): Promise<WorkspaceProbe> => {
  const projectConnectionCount: number =
    await ModelAPI.count<WorkspaceProjectAuthToken>({
      modelType: WorkspaceProjectAuthToken,
      query: {
        projectId: params.projectId,
        workspaceType: params.workspaceType,
      },
    });

  if (projectConnectionCount === 0) {
    return {
      isKnown: true,
      isConnectedForProject: false,
      isConnectedForUser: false,
    };
  }

  /*
   * Queried by user and workspace type without a project filter, matching what
   * the Slack and Microsoft Teams settings pages themselves do - the row
   * carries a projectId, but those pages treat the personal link as global and
   * a checklist that disagreed with the page it links to would be worse than
   * one that shares its imprecision.
   */
  const userConnectionCount: number =
    await ModelAPI.count<WorkspaceUserAuthToken>({
      modelType: WorkspaceUserAuthToken,
      query: {
        userId: params.userId,
        workspaceType: params.workspaceType,
      },
    });

  return {
    isKnown: true,
    isConnectedForProject: true,
    isConnectedForUser: userConnectionCount > 0,
  };
};

type LoadCustomFieldsFunction = (params: {
  projectId: ObjectID;
  userId: ObjectID;
}) => Promise<CustomFieldProbe>;

const loadCustomFieldProbe: LoadCustomFieldsFunction = async (params: {
  projectId: ObjectID;
  userId: ObjectID;
}): Promise<CustomFieldProbe> => {
  const fields: ListResult<TeamMemberCustomField> =
    await ModelAPI.getList<TeamMemberCustomField>({
      modelType: TeamMemberCustomField,
      query: {
        projectId: params.projectId,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        name: true,
      },
      sort: {},
    });

  if (fields.data.length === 0) {
    return {
      isKnown: true,
      fieldCount: 0,
      filledFieldCount: 0,
    };
  }

  const profiles: ListResult<ProjectUserProfile> =
    await ModelAPI.getList<ProjectUserProfile>({
      modelType: ProjectUserProfile,
      query: {
        projectId: params.projectId,
        userId: params.userId,
      },
      limit: 1,
      skip: 0,
      select: {
        customFields: true,
      },
      sort: {},
    });

  /*
   * Counted by VALUE, never by row existence: opening the Custom Fields page
   * creates an empty ProjectUserProfile as a side effect, so "has a profile
   * row" is true for anyone who has ever looked at the page and says nothing
   * about whether they filled anything in.
   */
  const values: JSONObject = (profiles.data[0]?.customFields ||
    {}) as JSONObject;

  const filledFieldCount: number = fields.data.filter(
    (field: TeamMemberCustomField): boolean => {
      const value: unknown = field.name ? values[field.name] : undefined;

      if (value === undefined || value === null) {
        return false;
      }

      return String(value).trim().length > 0;
    },
  ).length;

  return {
    isKnown: true,
    fieldCount: fields.data.length,
    filledFieldCount: filledFieldCount,
  };
};

/*
 * The whole checklist for one person in one project: the readiness first -
 * the one required read, whose failure is thrown as it came, for the caller
 * to say in the reader's words (API.getFriendlyMessage) - then the probes.
 *
 * Each read is handed on to where the rest of the Dashboard reads it: the
 * person's readiness to the bell (MyReadiness), which asks somebody on
 * call to finish their setup (#7040), and whether essential steps are left
 * to the page User Settings opens on (UserSettingsLanding, #7039).
 */
export const loadSetupChecklist: (data: {
  userId: string;
  projectId: string;
  // The Recheck button: past the server's cache of the readiness.
  isRecheck?: boolean | undefined;
}) => Promise<SetupChecklist> = async (data: {
  userId: string;
  projectId: string;
  isRecheck?: boolean | undefined;
}): Promise<SetupChecklist> => {
  const projectId: ObjectID = new ObjectID(data.projectId);
  const userId: ObjectID = new ObjectID(data.userId);

  const url: URL = URL.fromString(APP_API_URL.toString()).addRoute(
    `/on-call-readiness/user/${data.userId}`,
  );

  /*
   * Readiness is cached server-side for 60 seconds, which is right for a
   * page load and wrong for the Recheck button: the whole reason somebody
   * presses it is that they have just fixed something in another tab, and a
   * button that re-reads a cache computed before the fix reports the old
   * answer and reads as broken. `refresh` is the server's documented
   * bypass. It is deliberately NOT set on the automatic load, where the
   * cache is doing its job.
   */
  if (data.isRecheck) {
    url.addQueryParam("refresh", "true");
  }

  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: url,
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  /*
   * The per-user route answers with a bare UserReadiness rather than a
   * summary; parseUserReadiness wraps it into the one shape ReadinessTypes
   * knows how to read. Hand-rolling a second reader for this payload is how
   * the two would drift apart the next time the server adds a field.
   */
  const readiness: UserReadinessWire | undefined = parseUserReadiness(
    response.data,
  );

  if (!readiness) {
    throw new Error("Could not read your notification setup.");
  }

  MyReadiness.record({
    projectId: data.projectId,
    userId: data.userId,
    readiness: readiness,
  });

  /*
   * The project's own switches, read once and used twice: the fallback flag
   * decides whether a rule gap is a delayed page or a lost one, and the four
   * channel flags decide which of the reader's verified methods can actually
   * carry anything.
   *
   * It is awaited BEFORE the probe fan-out rather than inside it because the
   * notification-settings answer genuinely depends on the channel flags - a
   * deliverability answer computed without them scores a switched-off
   * channel as working. The remaining probes do not depend on it and run
   * concurrently below.
   */
  const projectSettings: ProjectSettingsProbe =
    await loadProjectSettings(projectId);

  const isFallbackEnabled: boolean = projectSettings.isFallbackEnabled;
  const isFallbackKnown: boolean = projectSettings.isKnown;

  /*
   * The probes run together rather than in sequence: they are independent
   * reads of different tables and the page waits for the slowest, not the
   * sum. Each resolves to its own unknown value on failure, so one refused
   * request cannot suppress the others.
   */
  const [
    notificationSettingRows,
    incomingCall,
    slack,
    microsoftTeams,
    mattermost,
    customFields,
    calendarFeed,
  ]: [
    Array<UserNotificationSetting> | null,
    IncomingCallProbe,
    WorkspaceProbe,
    WorkspaceProbe,
    WorkspaceProbe,
    CustomFieldProbe,
    CalendarFeedProbe,
  ] = await Promise.all([
    loadNotificationSettingRows({
      projectId: projectId,
      userId: userId,
    }).catch((): null => {
      return null;
    }),
    loadIncomingCallProbe({
      projectId: projectId,
      userId: userId,
    }).catch((): IncomingCallProbe => {
      return UNKNOWN_INCOMING_CALL;
    }),
    loadWorkspaceProbe({
      projectId: projectId,
      userId: userId,
      workspaceType: WorkspaceType.Slack,
    }).catch((): WorkspaceProbe => {
      return UNKNOWN_WORKSPACE;
    }),
    loadWorkspaceProbe({
      projectId: projectId,
      userId: userId,
      workspaceType: WorkspaceType.MicrosoftTeams,
    }).catch((): WorkspaceProbe => {
      return UNKNOWN_WORKSPACE;
    }),
    loadWorkspaceProbe({
      projectId: projectId,
      userId: userId,
      workspaceType: WorkspaceType.Mattermost,
    }).catch((): WorkspaceProbe => {
      return UNKNOWN_WORKSPACE;
    }),
    loadCustomFieldProbe({
      projectId: projectId,
      userId: userId,
    }).catch((): CustomFieldProbe => {
      return UNKNOWN_CUSTOM_FIELDS;
    }),
    loadCalendarFeedProbe().catch((): CalendarFeedProbe => {
      return UNKNOWN_CALENDAR_FEED;
    }),
  ]);

  // Worked out here because it needs the workspaces' answers as well.
  const notificationSettings: NotificationSettingProbes =
    notificationSettingRows
      ? getNotificationSettingProbes({
          rows: notificationSettingRows,
          usableMethodTypes: getUsableMethodTypes({
            readiness: readiness,
            enabledChannels: {
              isKnown: projectSettings.isKnown,
              disabledMethodTypes: projectSettings.disabledMethodTypes,
            },
          }),
          workspaces: {
            [WorkspaceType.Slack]: slack,
            [WorkspaceType.MicrosoftTeams]: microsoftTeams,
            [WorkspaceType.Mattermost]: mattermost,
          },
        })
      : {
          onCallShiftAlerts: UNKNOWN_ON_CALL_SHIFT_ALERTS,
          deliverableSettings: UNKNOWN_DELIVERABLE_SETTINGS,
        };

  const checklist: SetupChecklist = buildSetupChecklist({
    readiness: readiness,
    isFallbackEnabled: isFallbackEnabled,
    isFallbackKnown: isFallbackKnown,
    onCallShiftAlerts: notificationSettings.onCallShiftAlerts,
    deliverableSettings: notificationSettings.deliverableSettings,
    incomingCall: incomingCall,
    slack: slack,
    microsoftTeams: microsoftTeams,
    customFields: customFields,
    calendarFeed: calendarFeed,
    /*
     * Read once every request above has answered, so the permission
     * snapshot they carry has arrived: a project owner or someone with
     * Manage Billing is sent to the switches, everyone else told who
     * can turn them on.
     */
    canTurnOnProjectChannels: canChangeProjectNotificationChannels(),
  });

  rememberLanding({
    userId: data.userId,
    projectId: data.projectId,
    hasEssentialStepsLeft: hasEssentialStepsLeft(checklist),
    now: Date.now(),
  });

  return checklist;
};

const useSetupChecklist: (
  options: UseSetupChecklistOptions,
) => SetupChecklistState = (
  options: UseSetupChecklistOptions,
): SetupChecklistState => {
  /*
   * Keyed on the strings, not the ObjectIDs. Callers build both from global
   * utils on every render, so an ObjectID in the dependency array never
   * compares equal and the effect would refetch forever.
   */
  const userIdString: string = options.userId?.toString() || "";
  const projectIdString: string = options.projectId?.toString() || "";

  /*
   * A checklist just read by whoever opened this page (User Settings'
   * forward, #7039) is shown as it is, not read a second time: the first
   * load is skipped once. Recheck reads it again, as always.
   */
  const initialChecklist: SetupChecklist | null =
    userIdString && projectIdString ? options.initialChecklist || null : null;
  const isFirstLoadSkippedRef: React.MutableRefObject<boolean> =
    useRef<boolean>(Boolean(initialChecklist));

  const [isLoading, setIsLoading] = useState<boolean>(
    Boolean(userIdString && projectIdString) && !initialChecklist,
  );
  const [error, setError] = useState<string>("");
  const [checklist, setChecklist] = useState<SetupChecklist | null>(
    initialChecklist,
  );

  const load: (isRecheck?: boolean) => Promise<void> = useCallback(
    async (isRecheck?: boolean): Promise<void> => {
      if (!userIdString || !projectIdString) {
        return;
      }

      setIsLoading(true);
      setError("");

      try {
        setChecklist(
          await loadSetupChecklist({
            userId: userIdString,
            projectId: projectIdString,
            isRecheck: isRecheck,
          }),
        );
      } catch (err) {
        setError(API.getFriendlyMessage(err));
        setChecklist(null);
      }

      setIsLoading(false);
    },
    [userIdString, projectIdString],
  );

  useEffect(() => {
    if (!userIdString || !projectIdString) {
      setIsLoading(false);
      setChecklist(null);
      setError("");
      return;
    }

    if (isFirstLoadSkippedRef.current) {
      isFirstLoadSkippedRef.current = false;
      return;
    }

    load().catch((err: unknown) => {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  }, [userIdString, projectIdString, load]);

  const recheck: () => Promise<void> = useCallback(async (): Promise<void> => {
    await load(true);
  }, [load]);

  return {
    isLoading: isLoading,
    error: error,
    checklist: checklist,
    reload: recheck,
  };
};

export default useSetupChecklist;
