import { PagingMethodChoice, splitMethodLabel } from "./PagingLadderMethods";
import {
  isOwnPhoneUsableUnverified,
  readAllowUnverifiedAdminPhoneNotificationsFor,
} from "../OwnUnverifiedAdminPhones";
import { loadCustomNotificationChannels } from "../../../Utils/CustomNotificationChannels";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import CustomNotificationChannel from "Common/Models/DatabaseModels/CustomNotificationChannel";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Project from "Common/Models/DatabaseModels/Project";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import UserEmail from "Common/Models/DatabaseModels/UserEmail";
import UserMattermost from "Common/Models/DatabaseModels/UserMattermost";
import UserMicrosoftTeams from "Common/Models/DatabaseModels/UserMicrosoftTeams";
import UserNotificationRule from "Common/Models/DatabaseModels/UserNotificationRule";
import UserPush from "Common/Models/DatabaseModels/UserPush";
import UserSlack from "Common/Models/DatabaseModels/UserSlack";
import UserSMS from "Common/Models/DatabaseModels/UserSMS";
import UserTelegram from "Common/Models/DatabaseModels/UserTelegram";
import UserWebhook from "Common/Models/DatabaseModels/UserWebhook";
import UserWhatsApp from "Common/Models/DatabaseModels/UserWhatsApp";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import {
  PAGING_LADDER_APPLY_ROUTE,
  PagingLadderCell,
  PagingLadderRule,
  PagingLadderStep,
  PagingMethodColumn,
  getChannelForPagingMethodColumn,
  getPagingLadderCells,
} from "Common/Types/NotificationRule/PagingLadder";
import {
  PagingLadderDefaultStep,
  readPagingLadderDefault,
} from "Common/Types/NotificationRule/PagingLadderDefault";
import ObjectID from "Common/Types/ObjectID";
import { isMobilePushDeviceType } from "Common/Types/PushNotification/ExpoPushDeviceType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import NotificationMethodUtil from "Common/UI/Utils/NotificationMethodUtil";
import ProjectUtil from "Common/UI/Utils/Project";

/*
 * WHAT HOW TO REACH ME READS AND WRITES (#6820).
 *
 * Reads: the project's severities (the grid's cards), the person's rules -
 * their ids and method ids only, never a method's number or address, so an
 * admin's view of a member reads nothing readiness did not already mask,
 * and the names of the server's custom channels, which are everybody's -
 * and, on your own page, your methods.
 *
 * Writes: a ladder, in one request (POST /paging-ladder/apply), which the
 * server turns into the rows of every card (PagingLadderService).
 */

export interface PagingLadderData {
  cells: Array<PagingLadderCell>;
  rules: Array<PagingLadderRule>;
  /*
   * The custom channels that the rules name, whether they are on or not
   * (#20730). Not known: they are among the person's methods, or have no name.
   */
  channelsOfRules?: Array<PagingMethodChoice> | undefined;
  // By severity id: the colour each card's title draws.
  severityColors: Record<string, string>;
  /*
   * The project asks everyone on call for a phone method (#7449): your own
   * page says so while you have none. Not known: not asked.
   */
  isPhoneMethodRequired?: boolean | undefined;
  /*
   * The project's default ladder (#7449), which a person's steps can start
   * from (#9445). Empty for none, or when it cannot be read.
   */
  defaultSteps?: Array<PagingLadderDefaultStep> | undefined;
}

// What the project says about how its members are paged.
interface ProjectPagingFacts {
  isPhoneMethodRequired: boolean;
  defaultSteps: Array<PagingLadderDefaultStep>;
}

/*
 * Whether the project asks everyone on call for a phone method, and its
 * default ladder, in one read: neither, when it cannot be read - the page
 * then says what it says without them. Any member may read both.
 */
const readProjectPagingFacts: () => Promise<ProjectPagingFacts> =
  async (): Promise<ProjectPagingFacts> => {
    try {
      const project: Project | null = await ModelAPI.getItem<Project>({
        modelType: Project,
        id: ProjectUtil.getCurrentProjectId()!,
        select: {
          requirePhoneMethodForOnCall: true,
          defaultPagingLadder: true,
        },
      });

      return {
        isPhoneMethodRequired: project?.requirePhoneMethodForOnCall === true,
        defaultSteps: readPagingLadderDefault(project?.defaultPagingLadder),
      };
    } catch {
      return { isPhoneMethodRequired: false, defaultSteps: [] };
    }
  };

// What a save did, as the server says.
export interface PagingLadderSaveResult {
  createdCount: number;
  updatedCount: number;
  deletedCount: number;
  unchangedCount: number;
}

/*
 * The columns a ladder reads off a rule: ids, never a method's identifier,
 * and the name of a custom channel.
 */
export const PAGING_LADDER_RULE_SELECT: Record<
  string,
  boolean | Record<string, boolean>
> = {
  _id: true,
  ruleType: true,
  incidentSeverityId: true,
  alertSeverityId: true,
  notifyAfterMinutes: true,
  isOptOut: true,
  pushNotificationLevel: true,
  repeatEveryMinutes: true,
  userEmailId: true,
  userSmsId: true,
  userCallId: true,
  userPushId: true,
  userWhatsAppId: true,
  userTelegramId: true,
  userSlackId: true,
  userMicrosoftTeamsId: true,
  userMattermostId: true,
  userWebhookId: true,
  customNotificationChannelId: true,
  customNotificationChannel: { name: true },
};

export class PagingLadderSaveError extends Error {}

const readSeverities: (
  modelType: typeof IncidentSeverity | typeof AlertSeverity,
) => Promise<Array<IncidentSeverity | AlertSeverity>> = async (
  modelType: typeof IncidentSeverity | typeof AlertSeverity,
): Promise<Array<IncidentSeverity | AlertSeverity>> => {
  const result: ListResult<IncidentSeverity | AlertSeverity> =
    await ModelAPI.getList<IncidentSeverity | AlertSeverity>({
      modelType: modelType,
      query: {
        projectId: ProjectUtil.getCurrentProjectId()!,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        name: true,
        color: true,
        isArchived: true,
      },
      // Most severe first, as the project's severity settings list them.
      sort: {
        order: SortOrder.Ascending,
      },
    });

  return result.data;
};

const toChoice: (data: {
  column: PagingMethodColumn;
  model: BaseModel;
  isVerified: boolean;
  // A number an administrator added that this server pages unverified (#12627).
  isUsableUnverified?: boolean | undefined;
  hasPushLevel?: boolean | undefined;
}) => PagingMethodChoice | null = (data: {
  column: PagingMethodColumn;
  model: BaseModel;
  isVerified: boolean;
  isUsableUnverified?: boolean | undefined;
  hasPushLevel?: boolean | undefined;
}): PagingMethodChoice | null => {
  if (!data.model.id) {
    return null;
  }

  const label: { title: string; identifier: string } = splitMethodLabel(
    NotificationMethodUtil.getLabel(data.model),
  );

  return {
    methodColumn: data.column,
    methodId: data.model.id.toString(),
    channel: getChannelForPagingMethodColumn(data.column),
    title: label.title,
    identifier: label.identifier,
    isVerified: data.isVerified,
    ...(data.isUsableUnverified && !data.isVerified
      ? { isUsableUnverified: true }
      : {}),
    hasPushLevel: Boolean(data.hasPushLevel),
  };
};

/*
 * The custom channels that the rules name (#20730). The list of the server's
 * channels holds those that are on: one that is turned off stays in the
 * rules, and is said to be off only when that list could be read.
 */
const readChannelsOfRules: (
  rules: ReadonlyArray<UserNotificationRule>,
) => Promise<Array<PagingMethodChoice>> = async (
  rules: ReadonlyArray<UserNotificationRule>,
): Promise<Array<PagingMethodChoice>> => {
  const channels: Map<string, PagingMethodChoice> = new Map();

  for (const rule of rules) {
    const model: CustomNotificationChannel | undefined =
      rule.customNotificationChannel;
    const id: ObjectID | undefined = rule.customNotificationChannelId;

    if (!model || !id) {
      continue;
    }

    model.id = id;

    const choice: PagingMethodChoice | null = toChoice({
      column: "customNotificationChannelId",
      model: model,
      isVerified: true,
    });

    if (choice) {
      channels.set(choice.methodId, choice);
    }
  }

  if (channels.size === 0) {
    return [];
  }

  let turnedOn: Array<CustomNotificationChannel> | null = null;

  try {
    turnedOn = await loadCustomNotificationChannels();
  } catch {
    turnedOn = null;
  }

  return [...channels.values()].map(
    (choice: PagingMethodChoice): PagingMethodChoice => {
      return {
        ...choice,
        isTurnedOff:
          turnedOn !== null &&
          !turnedOn.some((channel: CustomNotificationChannel): boolean => {
            return channel.id?.toString() === choice.methodId;
          }),
      };
    },
  );
};

export const loadPagingLadderData: (
  userId: ObjectID,
) => Promise<PagingLadderData> = async (
  userId: ObjectID,
): Promise<PagingLadderData> => {
  const [incidentSeverities, alertSeverities, ruleList, projectFacts]: [
    Array<IncidentSeverity | AlertSeverity>,
    Array<IncidentSeverity | AlertSeverity>,
    ListResult<UserNotificationRule>,
    ProjectPagingFacts,
  ] = await Promise.all([
    readSeverities(IncidentSeverity),
    readSeverities(AlertSeverity),
    ModelAPI.getList<UserNotificationRule>({
      modelType: UserNotificationRule,
      query: {
        projectId: ProjectUtil.getCurrentProjectId()!,
        userId: userId,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: PAGING_LADDER_RULE_SELECT as never,
      sort: {},
    }),
    readProjectPagingFacts(),
  ]);

  const severityColors: Record<string, string> = {};

  for (const severity of [...incidentSeverities, ...alertSeverities]) {
    if (severity.id && severity.color) {
      severityColors[severity.id.toString()] = severity.color.toString();
    }
  }

  return {
    cells: getPagingLadderCells({
      incidentSeverities: incidentSeverities,
      alertSeverities: alertSeverities,
    }),
    rules: ruleList.data as unknown as Array<PagingLadderRule>,
    channelsOfRules: await readChannelsOfRules(ruleList.data),
    severityColors: severityColors,
    isPhoneMethodRequired: projectFacts.isPhoneMethodRequired,
    defaultSteps: projectFacts.defaultSteps,
  };
};

/*
 * Your own methods: every verified one, and the emails and phone numbers
 * still waiting for their code, which the ladder offers to verify there -
 * a number an administrator added among them, which a step may name too
 * while this server pages it unverified (#12627).
 */
export const loadOwnPagingMethods: (
  userId: ObjectID,
) => Promise<Array<PagingMethodChoice>> = async (
  userId: ObjectID,
): Promise<Array<PagingMethodChoice>> => {
  const projectId: ObjectID = ProjectUtil.getCurrentProjectId()!;

  const list: <TModel extends BaseModel>(data: {
    modelType: { new (): TModel };
    select: JSONObject;
    verifiedOnly: boolean;
  }) => Promise<Array<TModel>> = async <TModel extends BaseModel>(data: {
    modelType: { new (): TModel };
    select: JSONObject;
    verifiedOnly: boolean;
  }): Promise<Array<TModel>> => {
    const result: ListResult<TModel> = await ModelAPI.getList<TModel>({
      modelType: data.modelType,
      query: {
        projectId: projectId,
        userId: userId,
        ...(data.verifiedOnly ? { isVerified: true } : {}),
      } as never,
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: data.select as never,
      sort: {},
    });

    return result.data;
  };

  const [
    emails,
    smses,
    calls,
    whatsApps,
    pushDevices,
    telegrams,
    slacks,
    teamsAccounts,
    mattermostAccounts,
    webhooks,
  ]: [
    Array<UserEmail>,
    Array<UserSMS>,
    Array<UserCall>,
    Array<UserWhatsApp>,
    Array<UserPush>,
    Array<UserTelegram>,
    Array<UserSlack>,
    Array<UserMicrosoftTeams>,
    Array<UserMattermost>,
    Array<UserWebhook>,
  ] = await Promise.all([
    list<UserEmail>({
      modelType: UserEmail,
      select: { email: true, isVerified: true },
      verifiedOnly: false,
    }),
    list<UserSMS>({
      modelType: UserSMS,
      select: { phone: true, isVerified: true, isAddedByAdmin: true },
      verifiedOnly: false,
    }),
    list<UserCall>({
      modelType: UserCall,
      select: { phone: true, isVerified: true, isAddedByAdmin: true },
      verifiedOnly: false,
    }),
    list<UserWhatsApp>({
      modelType: UserWhatsApp,
      select: { phone: true, isVerified: true },
      verifiedOnly: false,
    }),
    list<UserPush>({
      modelType: UserPush,
      select: { deviceName: true, deviceType: true },
      verifiedOnly: true,
    }),
    list<UserTelegram>({
      modelType: UserTelegram,
      select: { telegramUserHandle: true, telegramChatId: true },
      verifiedOnly: true,
    }),
    list<UserSlack>({
      modelType: UserSlack,
      select: { slackUserName: true, slackUserId: true },
      verifiedOnly: true,
    }),
    list<UserMicrosoftTeams>({
      modelType: UserMicrosoftTeams,
      select: { microsoftTeamsUserName: true, microsoftTeamsUserId: true },
      verifiedOnly: true,
    }),
    list<UserMattermost>({
      modelType: UserMattermost,
      select: { mattermostUserName: true, mattermostUserId: true },
      verifiedOnly: true,
    }),
    // Webhooks have no verification step: every one is usable.
    list<UserWebhook>({
      modelType: UserWebhook,
      select: { name: true },
      verifiedOnly: false,
    }),
  ]);

  /*
   * The server's custom channels, which nobody owns, never waited for: a
   * list that cannot be read leaves the rest as it is.
   */
  let customChannels: Array<CustomNotificationChannel> = [];

  try {
    customChannels = await loadCustomNotificationChannels();
  } catch {
    customChannels = [];
  }

  /*
   * Whether this server pages a number an administrator added before it is
   * verified (#11265): asked only when one of yours is such a number.
   */
  const allowUnverifiedAdminPhoneNotifications: boolean =
    await readAllowUnverifiedAdminPhoneNotificationsFor({
      userId: userId,
      rows: [...smses, ...calls],
    });

  const isUsableUnverified: (row: UserSMS | UserCall) => boolean = (
    row: UserSMS | UserCall,
  ): boolean => {
    return isOwnPhoneUsableUnverified({
      row: row,
      allowUnverifiedAdminPhoneNotifications:
        allowUnverifiedAdminPhoneNotifications,
    });
  };

  const choices: Array<PagingMethodChoice | null> = [
    ...pushDevices.map((model: UserPush) => {
      return toChoice({
        column: "userPushId",
        model: model,
        isVerified: true,
        hasPushLevel: isMobilePushDeviceType(model.deviceType),
      });
    }),
    ...emails.map((model: UserEmail) => {
      return toChoice({
        column: "userEmailId",
        model: model,
        isVerified: Boolean(model.isVerified),
      });
    }),
    ...slacks.map((model: UserSlack) => {
      return toChoice({
        column: "userSlackId",
        model: model,
        isVerified: true,
      });
    }),
    ...teamsAccounts.map((model: UserMicrosoftTeams) => {
      return toChoice({
        column: "userMicrosoftTeamsId",
        model: model,
        isVerified: true,
      });
    }),
    ...mattermostAccounts.map((model: UserMattermost) => {
      return toChoice({
        column: "userMattermostId",
        model: model,
        isVerified: true,
      });
    }),
    ...telegrams.map((model: UserTelegram) => {
      return toChoice({
        column: "userTelegramId",
        model: model,
        isVerified: true,
      });
    }),
    ...whatsApps.map((model: UserWhatsApp) => {
      return toChoice({
        column: "userWhatsAppId",
        model: model,
        isVerified: Boolean(model.isVerified),
      });
    }),
    ...smses.map((model: UserSMS) => {
      return toChoice({
        column: "userSmsId",
        model: model,
        isVerified: Boolean(model.isVerified),
        isUsableUnverified: isUsableUnverified(model),
      });
    }),
    ...calls.map((model: UserCall) => {
      return toChoice({
        column: "userCallId",
        model: model,
        isVerified: Boolean(model.isVerified),
        isUsableUnverified: isUsableUnverified(model),
      });
    }),
    ...webhooks.map((model: UserWebhook) => {
      return toChoice({
        column: "userWebhookId",
        model: model,
        isVerified: true,
      });
    }),
    ...customChannels.map((model: CustomNotificationChannel) => {
      return toChoice({
        column: "customNotificationChannelId",
        model: model,
        isVerified: true,
      });
    }),
  ];

  return choices.filter(
    (choice: PagingMethodChoice | null): choice is PagingMethodChoice => {
      return choice !== null;
    },
  );
};

/*
 * The body a save sends: the person (left out for your own), the steps,
 * and the cards that keep their own rules (#8890), left out for none.
 */
export const getPagingLadderSaveBody: (data: {
  userId?: ObjectID | undefined;
  steps: ReadonlyArray<PagingLadderStep>;
  keepCards?: ReadonlyArray<PagingLadderCell> | undefined;
}) => JSONObject = (data: {
  userId?: ObjectID | undefined;
  steps: ReadonlyArray<PagingLadderStep>;
  keepCards?: ReadonlyArray<PagingLadderCell> | undefined;
}): JSONObject => {
  const body: JSONObject = {
    steps: data.steps.map((step: PagingLadderStep): JSONObject => {
      const sent: JSONObject = {
        methodColumn: step.methodColumn,
        methodId: step.methodId,
        notifyAfterMinutes: step.notifyAfterMinutes,
      };

      if (step.methodColumn === "userPushId") {
        if (step.pushNotificationLevel) {
          sent["pushNotificationLevel"] = step.pushNotificationLevel;
        }

        if (step.repeatEveryMinutes !== undefined) {
          sent["repeatEveryMinutes"] = step.repeatEveryMinutes;
        }
      }

      return sent;
    }),
  };

  if (data.userId) {
    body["userId"] = data.userId.toString();
  }

  if (data.keepCards && data.keepCards.length > 0) {
    body["keepCards"] = data.keepCards.map(
      (cell: PagingLadderCell): JSONObject => {
        return { ruleType: cell.ruleType, severityId: cell.severityId };
      },
    );
  }

  return body;
};

export const savePagingLadder: (data: {
  userId?: ObjectID | undefined;
  steps: ReadonlyArray<PagingLadderStep>;
  keepCards?: ReadonlyArray<PagingLadderCell> | undefined;
}) => Promise<PagingLadderSaveResult> = async (data: {
  userId?: ObjectID | undefined;
  steps: ReadonlyArray<PagingLadderStep>;
  keepCards?: ReadonlyArray<PagingLadderCell> | undefined;
}): Promise<PagingLadderSaveResult> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        PAGING_LADDER_APPLY_ROUTE,
      ),
      data: getPagingLadderSaveBody(data),
      headers: { ...ModelAPI.getCommonHeaders() },
    });

  if (response instanceof HTTPErrorResponse) {
    throw new PagingLadderSaveError(API.getFriendlyMessage(response));
  }

  const body: JSONObject = (response.data || {}) as JSONObject;

  return {
    createdCount: Number(body["createdCount"]) || 0,
    updatedCount: Number(body["updatedCount"]) || 0,
    deletedCount: Number(body["deletedCount"]) || 0,
    unchangedCount: Number(body["unchangedCount"]) || 0,
  };
};
