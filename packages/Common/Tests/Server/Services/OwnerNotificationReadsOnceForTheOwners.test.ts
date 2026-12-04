import CustomNotificationChannel from "../../../Models/DatabaseModels/CustomNotificationChannel";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleTeam from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserMattermost from "../../../Models/DatabaseModels/UserMattermost";
import UserMicrosoftTeams from "../../../Models/DatabaseModels/UserMicrosoftTeams";
import UserNotificationEmailRollupItem from "../../../Models/DatabaseModels/UserNotificationEmailRollupItem";
import UserNotificationEmailRollupSetting from "../../../Models/DatabaseModels/UserNotificationEmailRollupSetting";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import UserPush from "../../../Models/DatabaseModels/UserPush";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import UserSlack from "../../../Models/DatabaseModels/UserSlack";
import UserTelegram from "../../../Models/DatabaseModels/UserTelegram";
import UserWebhook from "../../../Models/DatabaseModels/UserWebhook";
import UserWhatsApp from "../../../Models/DatabaseModels/UserWhatsApp";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import CallService from "../../../Server/Services/CallService";
import CustomNotificationChannelDeliveryService from "../../../Server/Services/CustomNotificationChannelDeliveryService";
import CustomNotificationChannelService from "../../../Server/Services/CustomNotificationChannelService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import MailService from "../../../Server/Services/MailService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import ProjectService from "../../../Server/Services/ProjectService";
import PushNotificationService from "../../../Server/Services/PushNotificationService";
import SmsService from "../../../Server/Services/SmsService";
import TelegramService from "../../../Server/Services/TelegramService";
import UserCallService from "../../../Server/Services/UserCallService";
import UserEmailService from "../../../Server/Services/UserEmailService";
import UserMattermostService from "../../../Server/Services/UserMattermostService";
import UserMicrosoftTeamsService from "../../../Server/Services/UserMicrosoftTeamsService";
import UserNotificationEmailRollupItemService from "../../../Server/Services/UserNotificationEmailRollupItemService";
import UserNotificationEmailRollupSettingService from "../../../Server/Services/UserNotificationEmailRollupSettingService";
import UserNotificationSettingService from "../../../Server/Services/UserNotificationSettingService";
import UserPushService from "../../../Server/Services/UserPushService";
import UserService from "../../../Server/Services/UserService";
import UserSlackService from "../../../Server/Services/UserSlackService";
import UserSmsService from "../../../Server/Services/UserSmsService";
import UserTelegramService from "../../../Server/Services/UserTelegramService";
import UserWebhookService from "../../../Server/Services/UserWebhookService";
import UserWhatsAppService from "../../../Server/Services/UserWhatsAppService";
import WebhookService from "../../../Server/Services/WebhookService";
import WhatsAppService from "../../../Server/Services/WhatsAppService";
import WorkspaceNotificationLogService from "../../../Server/Services/WorkspaceNotificationLogService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import WorkspaceUserNotificationService from "../../../Server/Services/WorkspaceUserNotificationService";
import CloudBudgetNotices, {
  CLOUD_BUDGET_NOTICE_KIND,
  CloudBudgetNoticeFacts,
} from "../../../Server/Utils/CloudCost/CloudBudgetNotices";
import { OwnerNotificationDelivery } from "../../../Server/Utils/Notification/OwnerNotificationDeliveries";
import logger from "../../../Server/Utils/Logger";
import EscalationRuleReach from "../../../Server/Utils/OnCall/EscalationRuleReach";
import OnCallLeaveNotices, {
  OnCallLeaver,
} from "../../../Server/Utils/OnCall/OnCallLeaveNotices";
import SharedReads, {
  SharedReadsPass,
} from "../../../Server/Utils/SharedReads";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import SlackUtil from "../../../Server/Utils/Workspace/Slack/Slack";
import { AggregateRow } from "../../../Server/Types/Database/AggregateBy";
import URL from "../../../Types/API/URL";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import TwilioConfig from "../../../Types/CallAndSMS/TwilioConfig";
import Email from "../../../Types/Email";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import { OwnerNotificationKind } from "../../../Types/Notification/OwnerNotificationDelivery";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";
import PositiveNumber from "../../../Types/PositiveNumber";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SMSMessage } from "../../../Types/SMS/SMS";
import { WhatsAppMessagePayload } from "../../../Types/WhatsApp/WhatsAppMessage";
import { WorkspacePayloadMarkdown } from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import RollupCategory from "../../../Types/NotificationSetting/NotificationEmailRollupCategory";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import {
  readUserIdAmongMembers,
  readUserIdWhileMember,
  UserIdAmongMembers,
  UserIdWhileMember,
} from "../TestingUtils/MembershipCondition";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * A NOTIFICATION'S OWNERS READ WHAT IS THEIRS ONCE, NOT ONCE EACH (#12334).
 *
 * An owner notification job tells each owner through
 * OwnerNotificationDelivery.tell, and each owner's sendUserNotification read
 * their setting for the event, then each channel the setting turns on read
 * their verified methods - emails, numbers, chat accounts, devices,
 * webhooks - and the project's Twilio settings and custom channels, owner by
 * owner: 30 owners with every channel on read about 30 times what one did.
 *
 * tell() now sends each owner's notification inside one pass that names
 * every owner it is to tell, and each of those reads is made once for all
 * of them. Here, against tables held in memory that answer one person's read
 * and everybody's alike:
 *
 *   - 30 owners read each table once, as 3 do: what a notification reads no
 *     longer grows with its owners;
 *   - every owner is sent exactly what they were sent when each read their
 *     own - the same messages, to the same addresses, numbers and accounts -
 *     somebody who has left the project nothing, as before;
 *   - the burst rollup holds back exactly the emails it held back, its count
 *     read once and the pass's own rows counted as it writes them;
 *   - a read for everybody that fails, or that cannot hold everybody's rows,
 *     leaves each owner to read their own, and nobody goes untold;
 *   - outside a pass - every other sender - each reads their own, as before.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "a0000000-0000-4000-8000-00000000000a",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "b0000000-0000-4000-8000-00000000000b",
);
const CHANNEL_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-00000000000c",
);
const BUDGET_ID: ObjectID = new ObjectID(
  "d0000000-0000-4000-8000-00000000000d",
);
const EVENT_TYPE: NotificationSettingEventType =
  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION;

const TWILIO_FOR_SMS: TwilioConfig = {
  accountSid: "AC-sms",
} as unknown as TwilioConfig;
const TWILIO_FOR_CALLS: TwilioConfig = {
  accountSid: "AC-calls",
} as unknown as TwilioConfig;

// A row of one of the tables, as stored: every column by its name.
type Row = Record<string, unknown> & {
  _id: string;
  userId: string;
  projectId: string;
};

interface Tables {
  members: Set<string>;
  settings: Array<Row>;
  emails: Array<Row>;
  smses: Array<Row>;
  calls: Array<Row>;
  whatsApps: Array<Row>;
  telegrams: Array<Row>;
  slacks: Array<Row>;
  teams: Array<Row>;
  mattermosts: Array<Row>;
  webhooks: Array<Row>;
  pushes: Array<Row>;
  rollupItems: Array<Row>;
  rollupSettings: Array<Row>;
}

// One read of a table: for one person, or for everybody named at once.
interface ReadMade {
  table: string;
  isForEverybody: boolean;
  people: number;
}

// One message handed to a sender, by its channel.
interface Sent {
  channel: string;
  what: unknown;
}

// The people a read's user condition names, and whether only members count.
interface Whose {
  userIds: Set<string>;
  isMembersOnly: boolean;
  isForEverybody: boolean;
}

// A read's other conditions, as these tables answer them.
type Conditions = Record<string, unknown>;

const ALIAS: string = '"row"."userId"';

let nextRowNumber: number = 0;

function rowId(): string {
  nextRowNumber++;
  return `f0000000-0000-4000-8000-${nextRowNumber.toString().padStart(12, "0")}`;
}

function ownerId(index: number): ObjectID {
  return new ObjectID(
    `10000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
  );
}

function ownerName(index: number): string {
  return `Owner ${index}`;
}

// The ids QueryHelper.any names, or null when `value` is not its condition.
function readIdsIn(value: unknown): Array<string> | null {
  if (
    !(value instanceof FindOperator) ||
    value.type !== "raw" ||
    typeof value.getSql !== "function"
  ) {
    return null;
  }

  const parameters: Array<[string, unknown]> = Object.entries(
    (value.objectLiteralParameters as Record<string, unknown> | undefined) ||
      {},
  );

  if (parameters.length !== 1 || !Array.isArray(parameters[0]![1])) {
    return null;
  }

  const key: string = parameters[0]![0];
  const ids: Array<unknown> = parameters[0]![1] as Array<unknown>;

  if (
    (value.getSql as (alias: string) => string)(ALIAS) !==
    `(${ALIAS} IN (:...${key}))`
  ) {
    return null;
  }

  return ids.map((id: unknown): string => {
    return String(id);
  });
}

function whose(value: unknown): Whose {
  if (value instanceof ObjectID || typeof value === "string") {
    return {
      userIds: new Set<string>([value.toString().toLowerCase()]),
      isMembersOnly: false,
      isForEverybody: false,
    };
  }

  const among: UserIdAmongMembers | null = readUserIdAmongMembers(value);

  if (among) {
    expect(among.projectId).toBe(PROJECT_ID.toString());

    return {
      userIds: new Set<string>(
        among.userIds.map((userId: string): string => {
          return userId.toLowerCase();
        }),
      ),
      isMembersOnly: true,
      isForEverybody: true,
    };
  }

  const whileMember: UserIdWhileMember | null = readUserIdWhileMember(value);

  if (whileMember) {
    expect(whileMember.projectId).toBe(PROJECT_ID.toString());

    return {
      userIds: new Set<string>([whileMember.userId.toLowerCase()]),
      isMembersOnly: true,
      isForEverybody: false,
    };
  }

  const ids: Array<string> | null = readIdsIn(value);

  if (ids) {
    return {
      userIds: new Set<string>(
        ids.map((id: string): string => {
          return id.toLowerCase();
        }),
      ),
      isMembersOnly: false,
      isForEverybody: true,
    };
  }

  throw new Error("A read of people these tables do not know how to answer.");
}

function isMatching(row: Row, conditions: Conditions): boolean {
  for (const [column, value] of Object.entries(conditions)) {
    if (column === "userId") {
      continue;
    }

    const wanted: unknown =
      value instanceof ObjectID || value instanceof Email
        ? value.toString()
        : value;

    if (row[column] !== wanted) {
      return false;
    }
  }

  return true;
}

/*
 * Answers `service`'s findBy from `rows`, as Postgres would: the rows of the
 * people the user condition names (members only, when it says so), meeting
 * the other conditions, by id, up to the limit, holding the columns
 * selected.
 */
function answerReads<TModel extends DatabaseBaseModel>(data: {
  table: string;
  service: DatabaseService<TModel>;
  model: new () => TModel;
  rows: () => Array<Row>;
  members: () => Set<string>;
  reads: Array<ReadMade>;
  method?: "findBy" | "findOneBy" | undefined;
}): void {
  const read: (findBy: {
    query: Conditions;
    select: Record<string, unknown>;
    limit?: unknown;
  }) => Array<TModel> = (findBy: {
    query: Conditions;
    select: Record<string, unknown>;
    limit?: unknown;
  }): Array<TModel> => {
    const people: Whose = whose(findBy.query["userId"]);

    data.reads.push({
      table: data.table,
      isForEverybody: people.isForEverybody,
      people: people.userIds.size,
    });

    const limit: number =
      typeof findBy.limit === "number"
        ? findBy.limit
        : findBy.limit instanceof PositiveNumber
          ? findBy.limit.toNumber()
          : Number.MAX_SAFE_INTEGER;

    return data
      .rows()
      .filter((row: Row): boolean => {
        return (
          people.userIds.has(row.userId) &&
          (!people.isMembersOnly || data.members().has(row.userId)) &&
          isMatching(row, findBy.query)
        );
      })
      .sort((a: Row, b: Row): number => {
        return a._id.localeCompare(b._id);
      })
      .slice(0, limit)
      .map((row: Row): TModel => {
        const model: TModel = new data.model();

        for (const column of Object.keys(findBy.select)) {
          if (column === "userId") {
            (model as unknown as Record<string, unknown>)[column] =
              new ObjectID(row.userId);
          } else if (row[column] !== undefined) {
            (model as unknown as Record<string, unknown>)[column] = row[column];
          }
        }

        return model;
      });
  };

  jest.spyOn(data.service, "findBy").mockImplementation((async (
    findBy: never,
  ): Promise<Array<TModel>> => {
    return read(findBy);
  }) as never);

  if (data.method === "findOneBy") {
    jest.spyOn(data.service, "findOneBy").mockImplementation((async (
      findOneBy: never,
    ): Promise<TModel | null> => {
      return (
        read({
          ...(findOneBy as unknown as {
            query: Conditions;
            select: Record<string, unknown>;
          }),
          limit: 1,
        })[0] || null
      );
    }) as never);
  }
}

// An owner with every method: verified, and one of each not verified.
function addOwner(
  tables: Tables,
  index: number,
  options: {
    isMember?: boolean | undefined;
    hasSetting?: boolean | undefined;
    channels?: Partial<Record<string, boolean>> | undefined;
    emails?: Array<string> | undefined;
  } = {},
): User {
  const id: ObjectID = ownerId(index);
  const userId: string = id.toString();
  const projectId: string = PROJECT_ID.toString();
  const base: () => Row = (): Row => {
    return { _id: rowId(), userId: userId, projectId: projectId };
  };

  if (options.isMember !== false) {
    tables.members.add(userId);
  }

  if (options.hasSetting !== false) {
    tables.settings.push({
      ...base(),
      eventType: EVENT_TYPE,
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
      alertByCustomChannel: true,
      ...(options.channels || {}),
    });
  }

  for (const address of options.emails || [`owner${index}@example.com`]) {
    tables.emails.push({
      ...base(),
      isVerified: true,
      email: new Email(address),
    });
  }

  tables.emails.push({
    ...base(),
    isVerified: false,
    email: new Email(`unverified${index}@example.com`),
  });

  const number: string = `+1555${index.toString().padStart(7, "0")}`;

  for (const [list, column] of [
    [tables.smses, "phone"],
    [tables.calls, "phone"],
    [tables.whatsApps, "phone"],
  ] as Array<[Array<Row>, string]>) {
    list.push({ ...base(), isVerified: true, [column]: new Phone(number) });
    list.push({
      ...base(),
      isVerified: false,
      [column]: new Phone(`+1666${index.toString().padStart(7, "0")}`),
    });
  }

  tables.telegrams.push({
    ...base(),
    isVerified: true,
    telegramChatId: `chat-${index}`,
  });
  tables.slacks.push({
    ...base(),
    isVerified: true,
    slackUserId: `U${index}`,
  });
  tables.teams.push({
    ...base(),
    isVerified: true,
    microsoftTeamsUserId: `teams-${index}`,
  });
  tables.mattermosts.push({
    ...base(),
    isVerified: true,
    mattermostUserId: `mattermost-${index}`,
  });
  tables.webhooks.push({
    ...base(),
    webhookUrl: `https://hooks.example.com/${index}`,
    secret: `secret-${index}`,
    name: `Hook ${index}`,
  });
  tables.pushes.push({
    ...base(),
    isVerified: true,
    deviceToken: `token-${index}`,
    deviceType: "web",
    deviceName: `Laptop ${index}`,
  });

  const user: User = new User();
  user.id = id;
  user.name = ownerName(index) as never;

  return user;
}

function emptyTables(): Tables {
  return {
    members: new Set<string>(),
    settings: [],
    emails: [],
    smses: [],
    calls: [],
    whatsApps: [],
    telegrams: [],
    slacks: [],
    teams: [],
    mattermosts: [],
    webhooks: [],
    pushes: [],
    rollupItems: [],
    rollupSettings: [],
  };
}

function notificationFor(
  user: User,
): Parameters<typeof UserNotificationSettingService.sendUserNotification>[0] {
  return {
    userId: user.id!,
    projectId: PROJECT_ID,
    eventType: EVENT_TYPE,
    emailEnvelope: {
      subject: "[New Incident #7] - Checkout is down",
      templateType: EmailTemplateType.IncidentOwnerResourceCreated,
      vars: {
        incidentTitle: "Checkout is down",
        incidentViewLink: "https://oneuptime.example/incidents/7",
      },
    } as unknown as EmailEnvelope,
    smsMessage: {
      message: "New incident created: #7 (Checkout is down).",
    } as SMSMessage,
    callRequestMessage: {
      data: [{ sayMessage: "New incident created: Checkout is down." }],
    } as unknown as CallRequestMessage,
    pushNotificationMessage: {
      title: "New incident",
      body: "Checkout is down",
    } as PushNotificationMessage,
    whatsAppMessage: {
      templateKey: "oneuptime_incident_created_owner_notification",
      templateVariables: { incident_title: "Checkout is down" },
    } as unknown as WhatsAppMessagePayload,
    incidentId: INCIDENT_ID,
  };
}

describe("a notification's owners read what is theirs once (#12334)", () => {
  let tables: Tables;
  let reads: Array<ReadMade>;
  let sent: Array<Sent>;
  let twilioReads: Array<TwilioMessageKind>;
  let customChannelReads: number;
  let projectReads: number;

  // Everything a send is handed, as its channel and recipient.
  function record(
    channel: string,
  ): (...args: Array<unknown>) => Promise<never> {
    return async (...args: Array<unknown>): Promise<never> => {
      const what: Array<Record<string, unknown>> = JSON.parse(
        JSON.stringify(args),
      );

      /*
       * A webhook's timestamp is the moment it went out: named apart from
       * what it says, once it is seen to be a time.
       */
      if (channel === "webhook") {
        const payload: Record<string, unknown> = what[0]!["payload"] as Record<
          string,
          unknown
        >;
        expect(Number.isNaN(Date.parse(String(payload["timestamp"])))).toBe(
          false,
        );
        what[0] = { ...what[0], payload: { ...payload, timestamp: "now" } };
      }

      sent.push({ channel: channel, what: what });
      return undefined as never;
    };
  }

  // The address an email went to.
  function emailAddressOf(one: Sent): string {
    return (one.what as Array<{ toEmail: { value: string } }>)[0]!.toEmail
      .value;
  }

  // Lets the sends a notification does not wait for - push, custom channels - go out.
  async function settle(): Promise<void> {
    for (let turn: number = 0; turn < 5; turn++) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 0);
      });
    }
  }

  function readsOf(table: string): Array<ReadMade> {
    return reads.filter((read: ReadMade): boolean => {
      return read.table === table;
    });
  }

  // How many times each table was read, by table.
  function readCounts(): Record<string, number> {
    const counts: Record<string, number> = {};

    for (const read of reads) {
      counts[read.table] = (counts[read.table] || 0) + 1;
    }

    counts["twilio"] = twilioReads.length;
    counts["customChannels"] = customChannelReads;
    counts["project"] = projectReads;

    return counts;
  }

  // What each channel was handed, in an order that does not depend on timing.
  function sentInOrder(): Array<string> {
    return sent
      .map((one: Sent): string => {
        return JSON.stringify(one);
      })
      .sort();
  }

  // Each owner told through one delivery, as the owner jobs tell them.
  async function tellThroughADelivery(owners: Array<User>): Promise<void> {
    const delivery: OwnerNotificationDelivery = new OwnerNotificationDelivery({
      notification: {
        kind: OwnerNotificationKind.IncidentCreated,
        projectId: PROJECT_ID,
        resourceId: INCIDENT_ID,
        eventId: INCIDENT_ID,
        occurrence: 1,
      },
      isProjectOwners: false,
      owners: owners.map((user: User): { user: User; rowId: null } => {
        return { user: user, rowId: null };
      }),
      toldEarlier: [],
    });

    for (const owner of owners) {
      expect(
        await delivery.tell(owner, async (): Promise<void> => {
          await UserNotificationSettingService.sendUserNotification(
            notificationFor(owner),
          );
        }),
      ).toBe(true);
    }

    await settle();
  }

  // Each owner told on their own, as before #12334.
  async function tellEachOnTheirOwn(owners: Array<User>): Promise<void> {
    for (const owner of owners) {
      await UserNotificationSettingService.sendUserNotification(
        notificationFor(owner),
      );
    }

    await settle();
  }

  function owners(count: number, from: number = 1): Array<User> {
    const made: Array<User> = [];

    for (let index: number = from; index < from + count; index++) {
      made.push(addOwner(tables, index));
    }

    return made;
  }

  beforeEach(() => {
    nextRowNumber = 0;
    tables = emptyTables();
    reads = [];
    sent = [];
    twilioReads = [];
    customChannelReads = 0;
    projectReads = 0;

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    const members: () => Set<string> = (): Set<string> => {
      return tables.members;
    };

    answerReads({
      table: "settings",
      service: UserNotificationSettingService,
      model: UserNotificationSetting,
      rows: (): Array<Row> => {
        return tables.settings;
      },
      members: members,
      reads: reads,
      method: "findOneBy",
    });

    // The rows of a table as the test now holds them.
    const rowsOf: (table: keyof Tables) => Array<Row> = (
      table: keyof Tables,
    ): Array<Row> => {
      return tables[table] as Array<Row>;
    };

    for (const [table, service, model] of [
      ["emails", UserEmailService, UserEmail],
      ["smses", UserSmsService, UserSMS],
      ["calls", UserCallService, UserCall],
      ["whatsApps", UserWhatsAppService, UserWhatsApp],
      ["telegrams", UserTelegramService, UserTelegram],
      ["slacks", UserSlackService, UserSlack],
      ["teams", UserMicrosoftTeamsService, UserMicrosoftTeams],
      ["mattermosts", UserMattermostService, UserMattermost],
      ["webhooks", UserWebhookService, UserWebhook],
      ["pushes", UserPushService, UserPush],
    ] as Array<
      [
        keyof Tables,
        DatabaseService<DatabaseBaseModel>,
        new () => DatabaseBaseModel,
      ]
    >) {
      answerReads({
        table: table,
        service: service,
        model: model,
        rows: (): Array<Row> => {
          return rowsOf(table);
        },
        members: members,
        reads: reads,
      });
    }

    answerReads({
      table: "rollupSettings",
      service: UserNotificationEmailRollupSettingService,
      model: UserNotificationEmailRollupSetting,
      rows: (): Array<Row> => {
        return tables.rollupSettings;
      },
      members: members,
      reads: reads,
      method: "findOneBy",
    });

    // The burst rollup's rows: counted for one address, or grouped for everybody.
    jest
      .spyOn(UserNotificationEmailRollupItemService, "countBy")
      .mockImplementation((async (countBy: {
        query: Conditions;
      }): Promise<PositiveNumber> => {
        const people: Whose = whose(countBy.query["userId"]);
        reads.push({
          table: "rollupItems",
          isForEverybody: false,
          people: people.userIds.size,
        });

        return new PositiveNumber(
          tables.rollupItems.filter((row: Row): boolean => {
            return (
              people.userIds.has(row.userId) &&
              row["projectId"] === PROJECT_ID.toString() &&
              row["toEmail"] === String(countBy.query["toEmail"]) &&
              row["rollupCategory"] === countBy.query["rollupCategory"]
            );
          }).length,
        );
      }) as never);

    jest
      .spyOn(UserNotificationEmailRollupItemService, "aggregateBy")
      .mockImplementation((async (aggregateBy: {
        query: Conditions;
      }): Promise<Array<AggregateRow>> => {
        const people: Whose = whose(aggregateBy.query["userId"]);
        reads.push({
          table: "rollupItems",
          isForEverybody: true,
          people: people.userIds.size,
        });

        const counts: Map<string, AggregateRow> = new Map<
          string,
          AggregateRow
        >();

        for (const row of tables.rollupItems) {
          if (
            !people.userIds.has(row.userId) ||
            row["projectId"] !== PROJECT_ID.toString() ||
            row["rollupCategory"] !== aggregateBy.query["rollupCategory"]
          ) {
            continue;
          }

          const key: string = `${row.userId}|${String(row["toEmail"])}`;
          const counted: AggregateRow = counts.get(key) || {
            userId: row.userId,
            toEmail: String(row["toEmail"]),
            itemCount: "0",
          };

          counted["itemCount"] = String(Number(counted["itemCount"]) + 1);
          counts.set(key, counted);
        }

        return Array.from(counts.values());
      }) as never);

    jest
      .spyOn(UserNotificationEmailRollupItemService, "create")
      .mockImplementation((async (createBy: {
        data: UserNotificationEmailRollupItem;
      }): Promise<UserNotificationEmailRollupItem> => {
        tables.rollupItems.push({
          _id: rowId(),
          userId: createBy.data.userId!.toString(),
          projectId: createBy.data.projectId!.toString(),
          toEmail: createBy.data.toEmail!.toString(),
          rollupCategory: createBy.data.rollupCategory,
          isSent: Boolean(createBy.data.sentAt),
        });

        return createBy.data;
      }) as never);

    jest
      .spyOn(ProjectCallSMSConfigService, "getProjectDefaultTwilioConfig")
      .mockImplementation(
        async (
          _projectId: ObjectID | undefined,
          kind: TwilioMessageKind,
        ): Promise<TwilioConfig | undefined> => {
          twilioReads.push(kind);
          return kind === TwilioMessageKind.SMS
            ? TWILIO_FOR_SMS
            : TWILIO_FOR_CALLS;
        },
      );

    jest
      .spyOn(CustomNotificationChannelService, "getChannelsThatAreOn")
      .mockImplementation(
        async (): Promise<Array<CustomNotificationChannel>> => {
          customChannelReads++;
          const channel: CustomNotificationChannel =
            new CustomNotificationChannel();
          channel.id = CHANNEL_ID;
          channel.name = "Pager bridge";
          return [channel];
        },
      );

    jest
      .spyOn(ProjectService, "findOneById")
      .mockImplementation((async (): Promise<Project> => {
        projectReads++;
        const project: Project = new Project();
        project.id = PROJECT_ID;
        project.name = "Checkout";
        return project;
      }) as never);

    // The people custom channels name: one person, or everybody at once.
    const userRead: (ids: Array<string>) => Array<User> = (
      ids: Array<string>,
    ): Array<User> => {
      return ids.map((id: string): User => {
        const user: User = new User();
        user.id = new ObjectID(id);
        user.name = `Person ${id.slice(-4)}` as never;
        user.email = new Email(`person-${id.slice(-4)}@example.com`);
        return user;
      });
    };

    jest
      .spyOn(UserService, "findOneById")
      .mockImplementation((async (findOneById: {
        id: ObjectID;
      }): Promise<User> => {
        reads.push({ table: "users", isForEverybody: false, people: 1 });
        return userRead([findOneById.id.toString()])[0]!;
      }) as never);

    jest.spyOn(UserService, "findBy").mockImplementation((async (findBy: {
      query: Conditions;
    }): Promise<Array<User>> => {
      const ids: Array<string> = readIdsIn(findBy.query["_id"]) || [];
      reads.push({
        table: "users",
        isForEverybody: true,
        people: ids.length,
      });
      return userRead(ids);
    }) as never);

    jest
      .spyOn(GlobalConfigService, "getPushNotificationsTurnedOff")
      .mockResolvedValue(false);

    jest.spyOn(MailService, "sendMail").mockImplementation(record("email"));
    jest.spyOn(SmsService, "sendSms").mockImplementation(record("sms"));
    jest.spyOn(CallService, "makeCall").mockImplementation(record("call"));
    jest
      .spyOn(WhatsAppService, "sendWhatsAppMessage")
      .mockImplementation(record("whatsApp"));
    jest
      .spyOn(TelegramService, "sendTelegramMessage")
      .mockImplementation(record("telegram"));
    jest
      .spyOn(WorkspaceUserNotificationService, "sendDirectMessageToUser")
      .mockImplementation(record("chat"));
    jest
      .spyOn(PushNotificationService, "sendPushNotification")
      .mockImplementation(record("push"));
    jest
      .spyOn(WebhookService, "sendWebhook")
      .mockImplementation(record("webhook"));
    jest
      .spyOn(CustomNotificationChannelDeliveryService, "send")
      .mockImplementation((async (...args: Array<unknown>): Promise<never> => {
        const request: { payload: Record<string, unknown> } = args[0] as {
          payload: Record<string, unknown>;
        };
        // Its time is the moment it went out: named apart from what it says.
        sent.push({
          channel: "customChannel",
          what: { ...request, payload: { ...request.payload, sentAt: "now" } },
        });
        return { ok: true, message: "" } as never;
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("30 owners read each table once, as 3 do: what a notification reads does not grow with its owners", async () => {
    await tellThroughADelivery(owners(30));
    const thirty: Record<string, number> = readCounts();

    // Each read was for everybody at once.
    expect(
      reads.filter((read: ReadMade): boolean => {
        return !read.isForEverybody;
      }),
    ).toEqual([]);
    expect(readsOf("settings")[0]!.people).toBe(30);

    expect(thirty).toEqual({
      settings: 1,
      emails: 1,
      rollupItems: 1,
      smses: 1,
      whatsApps: 1,
      telegrams: 1,
      slacks: 1,
      teams: 1,
      mattermosts: 1,
      calls: 1,
      pushes: 1,
      webhooks: 1,
      users: 1,
      twilio: 2,
      customChannels: 1,
      project: 1,
    });

    // Every owner was reached on every channel: one of each, each.
    expect(
      sent.filter((one: Sent): boolean => {
        return one.channel === "email";
      }),
    ).toHaveLength(30);
    expect(
      sent.filter((one: Sent): boolean => {
        return one.channel === "chat";
      }),
    ).toHaveLength(90);

    // And 3 owners read as much.
    tables = emptyTables();
    reads.length = 0;
    sent.length = 0;
    twilioReads.length = 0;
    customChannelReads = 0;
    projectReads = 0;

    await tellThroughADelivery(owners(3, 100));

    expect(readCounts()).toEqual(thirty);
  });

  test("each owner reading their own read every table once an owner: 30 owners, 30 times", async () => {
    await tellEachOnTheirOwn(owners(30));

    const counts: Record<string, number> = readCounts();

    expect(counts["settings"]).toBe(30);
    expect(counts["emails"]).toBe(30);
    expect(counts["smses"]).toBe(30);
    expect(counts["pushes"]).toBe(30);
    expect(counts["webhooks"]).toBe(30);
    expect(counts["twilio"]).toBe(60);
    expect(
      reads.filter((read: ReadMade): boolean => {
        return read.isForEverybody;
      }),
    ).toEqual([]);
  });

  test("every owner is sent exactly what they were sent when each read their own", async () => {
    // Owners as they come: some with a channel off, two emails, a leaver, no setting.
    const build: () => Array<User> = (): Array<User> => {
      nextRowNumber = 0;
      tables = emptyTables();

      const made: Array<User> = owners(12);

      made.push(
        addOwner(tables, 13, {
          channels: { alertBySMS: false, alertBySlack: false },
        }),
      );
      made.push(
        addOwner(tables, 14, {
          emails: ["first14@example.com", "second14@example.com"],
        }),
      );
      // Left the project: their rows are still there.
      made.push(addOwner(tables, 15, { isMember: false }));
      // Never set anything up for this event.
      made.push(addOwner(tables, 16, { hasSetting: false }));
      made.push(
        addOwner(tables, 17, {
          channels: {
            alertByEmail: false,
            alertByPush: false,
            alertByCustomChannel: false,
          },
        }),
      );

      return made;
    };

    await tellEachOnTheirOwn(build());
    const eachOnTheirOwn: Array<string> = sentInOrder();

    sent.length = 0;
    await tellThroughADelivery(build());

    expect(sentInOrder()).toEqual(eachOnTheirOwn);

    // Nobody who left, nor anybody with no setting, was sent anything.
    for (const index of [15, 16]) {
      const id: string = ownerId(index).toString();
      expect(
        sent.filter((one: Sent): boolean => {
          return JSON.stringify(one.what).includes(id);
        }),
      ).toEqual([]);
    }

    // The two addresses of one owner, each its own email.
    expect(
      sent
        .filter((one: Sent): boolean => {
          return one.channel === "email";
        })
        .map((one: Sent): string => {
          return emailAddressOf(one);
        })
        .filter((address: string): boolean => {
          return address.endsWith("14@example.com");
        })
        .sort(),
    ).toEqual(["first14@example.com", "second14@example.com"]);

    // Texts go through the default for texts, calls through the one for calls.
    for (const one of sent) {
      if (one.channel === "sms" || one.channel === "call") {
        expect(
          (one.what as Array<{ customTwilioConfig: TwilioConfig }>)[1]!
            .customTwilioConfig,
        ).toEqual(one.channel === "sms" ? TWILIO_FOR_SMS : TWILIO_FOR_CALLS);
      }
    }
  });

  /*
   * A person's setting for an event, seeded as the jobs seed it
   * (ensureSettingExistsForUser): counted, and made - email on - when they
   * have none. Returns the people whose setting was made, in turn.
   */
  function seedSettingsAsTheJobsDo(): Array<string> {
    const made: Array<string> = [];

    jest
      .spyOn(UserNotificationSettingService, "countBy")
      .mockImplementation((async (countBy: {
        query: Conditions;
      }): Promise<PositiveNumber> => {
        const userId: string = String(countBy.query["userId"]).toLowerCase();
        reads.push({
          table: "settingCounts",
          isForEverybody: false,
          people: 1,
        });

        return new PositiveNumber(
          tables.settings.filter((row: Row): boolean => {
            return (
              row.userId === userId &&
              row.projectId === String(countBy.query["projectId"]) &&
              row["eventType"] === countBy.query["eventType"]
            );
          }).length,
        );
      }) as never);

    jest
      .spyOn(UserNotificationSettingService, "create")
      .mockImplementation((async (createBy: {
        data: UserNotificationSetting;
      }): Promise<UserNotificationSetting> => {
        const userId: string = createBy.data.userId!.toString().toLowerCase();
        made.push(userId);
        tables.settings.push({
          _id: rowId(),
          userId: userId,
          projectId: createBy.data.projectId!.toString(),
          eventType: createBy.data.eventType,
          alertByEmail: createBy.data.alertByEmail,
          alertByPush: createBy.data.alertByPush,
        });

        return createBy.data;
      }) as never);

    return made;
  }

  // Each owner's setting seeded as they are told, as the owner-added jobs tell them.
  async function seedAndTellThroughADelivery(
    owners: Array<User>,
  ): Promise<void> {
    const delivery: OwnerNotificationDelivery = new OwnerNotificationDelivery({
      notification: {
        kind: OwnerNotificationKind.IncidentCreated,
        projectId: PROJECT_ID,
        resourceId: INCIDENT_ID,
        eventId: INCIDENT_ID,
        occurrence: 1,
      },
      isProjectOwners: false,
      owners: owners.map((user: User): { user: User; rowId: null } => {
        return { user: user, rowId: null };
      }),
      toldEarlier: [],
    });

    for (const owner of owners) {
      expect(
        await delivery.tell(owner, async (): Promise<void> => {
          await UserNotificationSettingService.ensureSettingExistsForUser({
            userId: owner.id!,
            projectId: PROJECT_ID,
            eventType: EVENT_TYPE,
          });
          await UserNotificationSettingService.sendUserNotification(
            notificationFor(owner),
          );
        }),
      ).toBe(true);
    }

    await settle();
  }

  function emailsSentTo(): Array<string> {
    return sent
      .filter((one: Sent): boolean => {
        return one.channel === "email";
      })
      .map((one: Sent): string => {
        return emailAddressOf(one);
      })
      .sort();
  }

  /*
   * The owner-added jobs seed each owner's setting for their event as they
   * tell them (ResourceOwnersAdded.tellOwnerAdded): the events are newer
   * than most members. The pass read every owner's setting at the first
   * owner's notification, before the others' settings were made, and
   * handed each of them none: they were not told.
   */
  test("REGRESSION: owners whose setting for the event is made as they are told are each told", async () => {
    // Nobody has a setting for the event yet, but owner 4.
    const made: Array<User> = [
      addOwner(tables, 1, { hasSetting: false }),
      addOwner(tables, 2, { hasSetting: false }),
      addOwner(tables, 3, { hasSetting: false }),
      addOwner(tables, 4, { channels: { alertBySMS: false } }),
    ];
    const seeded: Array<string> = seedSettingsAsTheJobsDo();

    await seedAndTellThroughADelivery(made);

    expect(seeded).toEqual(
      [1, 2, 3].map((index: number): string => {
        return ownerId(index).toString();
      }),
    );
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
      "owner3@example.com",
      "owner4@example.com",
    ]);

    // Each as their setting says: a made one emails alone, owner 4's calls too.
    expect(
      sent.filter((one: Sent): boolean => {
        return one.channel === "call";
      }),
    ).toHaveLength(1);
  });

  test("what owners whose setting is made as they are told are sent is what each was sent reading their own", async () => {
    const build: () => Array<User> = (): Array<User> => {
      nextRowNumber = 0;
      tables = emptyTables();

      return [
        addOwner(tables, 1),
        addOwner(tables, 2, { hasSetting: false }),
        addOwner(tables, 3, { hasSetting: false }),
        addOwner(tables, 4),
        addOwner(tables, 5, { hasSetting: false, isMember: false }),
      ];
    };

    seedSettingsAsTheJobsDo();

    const eachOnTheirOwn: Array<User> = build();

    for (const owner of eachOnTheirOwn) {
      await UserNotificationSettingService.ensureSettingExistsForUser({
        userId: owner.id!,
        projectId: PROJECT_ID,
        eventType: EVENT_TYPE,
      });
      await UserNotificationSettingService.sendUserNotification(
        notificationFor(owner),
      );
    }

    await settle();
    const sentEachOnTheirOwn: Array<string> = sentInOrder();

    sent.length = 0;
    await seedAndTellThroughADelivery(build());

    expect(sentInOrder()).toEqual(sentEachOnTheirOwn);
    // Owner 5 left the project: their seeded setting tells them nothing.
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
      "owner3@example.com",
      "owner4@example.com",
    ]);
  });

  /*
   * A cloud budget's notice seeds each person's setting as it tells them,
   * with a seeding of its own (addCloudBudgetNotificationSettings: its
   * channels follow the person's "Alert created" setting), inside the
   * delivery's pass (CloudBudgetNotices.tell). The pass read everybody's
   * setting at the first person's notice, before the others' were made, and
   * handed each of them none: of the people a budget's first notice was for,
   * only the first was told.
   */
  test("REGRESSION: the people a cloud budget notice tells, whose setting it makes as it tells them, are each told", async () => {
    const people: Array<User> = [
      addOwner(tables, 1, { hasSetting: false }),
      addOwner(tables, 2, { hasSetting: false }),
      addOwner(tables, 3, { hasSetting: false }),
    ];
    const seeded: Array<string> = seedSettingsAsTheJobsDo();
    const facts: CloudBudgetNoticeFacts = {
      budgetId: BUDGET_ID,
      projectId: PROJECT_ID,
      budgetName: "Payments",
      projectName: "Checkout",
      threshold: 80,
      title: 'Cloud budget "Payments" passed 80%',
      description: "$8,000 of $10,000 spent this month.",
      budgetLink: "https://oneuptime.example/cloud/budgets/1",
    };

    const told: number = await CloudBudgetNotices.tell({
      delivery: new OwnerNotificationDelivery({
        notification: {
          kind: CLOUD_BUDGET_NOTICE_KIND,
          projectId: PROJECT_ID,
          resourceId: BUDGET_ID,
          eventId: BUDGET_ID,
          occurrence: CloudBudgetNotices.getOccurrence({
            windowKey: "2026-10",
            threshold: 80,
          }),
        },
        isProjectOwners: false,
        owners: people.map((user: User): { user: User; rowId: null } => {
          return { user: user, rowId: null };
        }),
        toldEarlier: [],
      }),
      facts: facts,
    });
    await settle();

    expect(told).toBe(3);
    expect(seeded).toEqual(
      [1, 2, 3].map((index: number): string => {
        return ownerId(index).toString();
      }),
    );
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
      "owner3@example.com",
    ]);
  });

  /*
   * Every way the service makes a person's default setting for an event -
   * the plain one most events use, and the two that start from another
   * setting's channels - makes it so the person's notification in the same
   * pass reads it (createDefaultSetting).
   */
  test.each([
    {
      seeding: "ensureSettingExistsForUser",
      eventType:
        NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,
      seed: async (userId: ObjectID): Promise<void> => {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: userId,
          projectId: PROJECT_ID,
          eventType:
            NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,
        });
      },
    },
    {
      seeding: "addIncidentSlaBreachedNotificationSettings",
      eventType:
        NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
      seed: async (userId: ObjectID): Promise<void> => {
        await UserNotificationSettingService.addIncidentSlaBreachedNotificationSettings(
          userId,
          PROJECT_ID,
        );
      },
    },
    {
      seeding: "addCloudBudgetNotificationSettings",
      eventType:
        NotificationSettingEventType.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION,
      seed: async (userId: ObjectID): Promise<void> => {
        await UserNotificationSettingService.addCloudBudgetNotificationSettings(
          userId,
          PROJECT_ID,
        );
      },
    },
  ])(
    "a setting $seeding makes inside a pass is the one the person's notification reads",
    async (data: {
      seeding: string;
      eventType: NotificationSettingEventType;
      seed: (userId: ObjectID) => Promise<void>;
    }) => {
      const people: Array<User> = [
        addOwner(tables, 1, { hasSetting: false }),
        addOwner(tables, 2, { hasSetting: false }),
        addOwner(tables, 3, { hasSetting: false }),
      ];
      const seeded: Array<string> = seedSettingsAsTheJobsDo();

      await SharedReads.newPass({
        people: people.map((user: User): ObjectID => {
          return user.id!;
        }),
      }).run(async (): Promise<void> => {
        for (const person of people) {
          await data.seed(person.id!);
          await UserNotificationSettingService.sendUserNotification({
            ...notificationFor(person),
            eventType: data.eventType,
          });
        }
      });
      await settle();

      expect(seeded).toHaveLength(3);
      expect(emailsSentTo()).toEqual([
        "owner1@example.com",
        "owner2@example.com",
        "owner3@example.com",
      ]);
    },
  );

  test("the burst rollup holds back exactly the emails it held back, its count read once", async () => {
    /*
     * In the window already: owner 1 three emails of incidents (one under the
     * threshold), owner 2 four (at it), owner 3 four but opted out of
     * rollup, owner 4 three - and two verified rows of one address, so the
     * pass's own first email takes them to the threshold for the second.
     */
    const build: () => Array<User> = (): Array<User> => {
      nextRowNumber = 0;
      tables = emptyTables();

      const made: Array<User> = [
        addOwner(tables, 1),
        addOwner(tables, 2),
        addOwner(tables, 3),
        addOwner(tables, 4, {
          emails: ["owner4@example.com", "owner4@example.com"],
        }),
        addOwner(tables, 5),
      ];

      for (const [index, count] of [
        [1, 3],
        [2, 4],
        [3, 4],
        [4, 3],
      ] as Array<[number, number]>) {
        for (let item: number = 0; item < count; item++) {
          tables.rollupItems.push({
            _id: rowId(),
            userId: ownerId(index).toString(),
            projectId: PROJECT_ID.toString(),
            toEmail: `owner${index}@example.com`,
            rollupCategory: RollupCategory.Incidents,
          });
        }
      }

      tables.rollupSettings.push({
        _id: rowId(),
        userId: ownerId(3).toString(),
        projectId: PROJECT_ID.toString(),
        isEnabled: false,
      });

      return made;
    };

    const emailsSent: () => Array<string> = (): Array<string> => {
      return sent
        .filter((one: Sent): boolean => {
          return one.channel === "email";
        })
        .map((one: Sent): string => {
          return emailAddressOf(one);
        })
        .sort();
    };

    await tellEachOnTheirOwn(build());
    const eachOnTheirOwn: Array<string> = emailsSent();
    const itemsEachOnTheirOwn: Array<string> = tables.rollupItems
      .map((row: Row): string => {
        return `${row.userId} ${String(row["toEmail"])} ${String(row["isSent"])}`;
      })
      .sort();

    // Owner 2's is held back; owner 4's second email too.
    expect(eachOnTheirOwn).toEqual([
      "owner1@example.com",
      "owner3@example.com",
      "owner4@example.com",
      "owner5@example.com",
    ]);

    sent.length = 0;
    reads.length = 0;
    await tellThroughADelivery(build());

    expect(emailsSent()).toEqual(eachOnTheirOwn);
    expect(
      tables.rollupItems
        .map((row: Row): string => {
          return `${row.userId} ${String(row["toEmail"])} ${String(row["isSent"])}`;
        })
        .sort(),
    ).toEqual(itemsEachOnTheirOwn);

    // One count for everybody, and one read of who opted out.
    expect(readsOf("rollupItems")).toEqual([
      { table: "rollupItems", isForEverybody: true, people: 5 },
    ]);
    expect(readsOf("rollupSettings")).toEqual([
      { table: "rollupSettings", isForEverybody: true, people: 5 },
    ]);
  });

  test("a read for everybody that fails leaves each owner to read their own, once, and nobody goes untold", async () => {
    const made: Array<User> = owners(4);
    const findBy: SpyInstance<typeof UserNotificationSettingService.findBy> =
      UserNotificationSettingService.findBy as unknown as SpyInstance<
        typeof UserNotificationSettingService.findBy
      >;
    const answer: typeof UserNotificationSettingService.findBy =
      findBy.getMockImplementation()!;

    findBy.mockImplementationOnce((async (): Promise<never> => {
      reads.push({ table: "settings", isForEverybody: true, people: 4 });
      throw new Error("canceling statement due to statement timeout");
    }) as never);
    findBy.mockImplementation(answer);

    await tellThroughADelivery(made);

    // The read for everybody, tried once; then each their own.
    expect(readsOf("settings")).toEqual([
      { table: "settings", isForEverybody: true, people: 4 },
      { table: "settings", isForEverybody: false, people: 1 },
      { table: "settings", isForEverybody: false, people: 1 },
      { table: "settings", isForEverybody: false, people: 1 },
      { table: "settings", isForEverybody: false, people: 1 },
    ]);

    // Every owner reached, every other table still read once for all.
    expect(
      sent.filter((one: Sent): boolean => {
        return one.channel === "email";
      }),
    ).toHaveLength(4);
    expect(readsOf("emails")).toEqual([
      { table: "emails", isForEverybody: true, people: 4 },
    ]);
  });

  test("a read for everybody whose rows run up to its limit leaves each owner to read their own", async () => {
    const made: Array<User> = owners(3);
    const findBy: SpyInstance<typeof UserEmailService.findBy> =
      UserEmailService.findBy as unknown as SpyInstance<
        typeof UserEmailService.findBy
      >;
    const answer: typeof UserEmailService.findBy =
      findBy.getMockImplementation()!;

    // As if everybody's rows filled the read: it cannot say it has them all.
    findBy.mockImplementation((async (
      ...args: Parameters<typeof UserEmailService.findBy>
    ): Promise<Array<UserEmail>> => {
      const rows: Array<UserEmail> = await answer(...args);

      if (
        !(
          (args[0].query as Record<string, unknown>)["userId"] instanceof
          ObjectID
        )
      ) {
        return Array.from({ length: 10000 }, (): UserEmail => {
          return rows[0]!;
        });
      }

      return rows;
    }) as never);

    await tellThroughADelivery(made);

    expect(readsOf("emails")).toEqual([
      { table: "emails", isForEverybody: true, people: 3 },
      { table: "emails", isForEverybody: false, people: 1 },
      { table: "emails", isForEverybody: false, people: 1 },
      { table: "emails", isForEverybody: false, people: 1 },
    ]);
    expect(
      sent
        .filter((one: Sent): boolean => {
          return one.channel === "email";
        })
        .map((one: Sent): string => {
          return emailAddressOf(one);
        })
        .sort(),
    ).toEqual([
      "owner1@example.com",
      "owner2@example.com",
      "owner3@example.com",
    ]);
  });

  test("somebody else told inside the pass reads their own", async () => {
    const made: Array<User> = owners(2);
    const stranger: User = addOwner(tables, 50);

    const delivery: OwnerNotificationDelivery = new OwnerNotificationDelivery({
      notification: {
        kind: OwnerNotificationKind.IncidentCreated,
        projectId: PROJECT_ID,
        resourceId: INCIDENT_ID,
        eventId: INCIDENT_ID,
        occurrence: 1,
      },
      isProjectOwners: false,
      owners: made.map((user: User): { user: User; rowId: null } => {
        return { user: user, rowId: null };
      }),
      toldEarlier: [],
    });

    await delivery.tell(made[0]!, async (): Promise<void> => {
      await UserNotificationSettingService.sendUserNotification(
        notificationFor(made[0]!),
      );
      // Not one of the owners: a read of their own.
      await UserNotificationSettingService.sendUserNotification(
        notificationFor(stranger),
      );
    });
    await settle();

    expect(readsOf("settings")).toEqual([
      { table: "settings", isForEverybody: true, people: 2 },
      { table: "settings", isForEverybody: false, people: 1 },
    ]);
    expect(
      sent.filter((one: Sent): boolean => {
        return (
          one.channel === "email" &&
          emailAddressOf(one) === "owner50@example.com"
        );
      }),
    ).toHaveLength(1);
  });

  /*
   * #12603: the notifications that tell several people one after another,
   * each seeded as they are told - an SLA breach's owners, a security
   * case's people, a cost report's readers - tell them in one pass that
   * names them all, as a delivery does. Whether each has a setting for the
   * event yet is read once for everybody too (hasSettingFor), and only a
   * setting that read finds is taken from it.
   */
  async function seedAndTellInOnePass(people: Array<User>): Promise<void> {
    await SharedReads.newPass({
      people: people.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      for (const person of people) {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: person.id!,
          projectId: PROJECT_ID,
          eventType: EVENT_TYPE,
        });
        await UserNotificationSettingService.sendUserNotification(
          notificationFor(person),
        );
      }
    });

    await settle();
  }

  test("people a notification seeds and tells in one pass read each table once, whether they have a setting too: 30 as 3", async () => {
    seedSettingsAsTheJobsDo();

    const counted: Array<Record<string, number>> = [];

    for (const count of [3, 30]) {
      nextRowNumber = 0;
      tables = emptyTables();
      reads.length = 0;
      sent.length = 0;
      twilioReads.length = 0;
      customChannelReads = 0;
      projectReads = 0;

      await seedAndTellInOnePass(owners(count));

      // Each read was for everybody at once.
      expect(
        reads.filter((read: ReadMade): boolean => {
          return !read.isForEverybody;
        }),
      ).toEqual([]);
      expect(emailsSentTo()).toHaveLength(count);

      counted.push(readCounts());
    }

    expect(counted[1]).toEqual(counted[0]);
    // Whether they have a setting, then the setting: each read once.
    expect(counted[1]!["settings"]).toBe(2);
    expect(counted[1]!["settingCounts"]).toBeUndefined();
    expect(readsOf("settings")[0]!.people).toBe(30);
  });

  test("seeding each on their own counted every person's setting: 30 people, 30 counts", async () => {
    seedSettingsAsTheJobsDo();
    const made: Array<User> = owners(30);

    for (const person of made) {
      await UserNotificationSettingService.ensureSettingExistsForUser({
        userId: person.id!,
        projectId: PROJECT_ID,
        eventType: EVENT_TYPE,
      });
    }

    expect(readCounts()["settingCounts"]).toBe(30);
  });

  test("a person the read for everybody finds no setting for reads their own before theirs is made, and only they do", async () => {
    const build: () => Array<User> = (): Array<User> => {
      nextRowNumber = 0;
      tables = emptyTables();

      return [
        addOwner(tables, 1),
        addOwner(tables, 2, { hasSetting: false }),
        addOwner(tables, 3),
        addOwner(tables, 4, { hasSetting: false }),
        addOwner(tables, 5, { channels: { alertByCall: false } }),
        addOwner(tables, 6, { hasSetting: false, isMember: false }),
      ];
    };

    const seeded: Array<string> = seedSettingsAsTheJobsDo();

    // Each seeded and told on their own, as before.
    for (const person of build()) {
      await UserNotificationSettingService.ensureSettingExistsForUser({
        userId: person.id!,
        projectId: PROJECT_ID,
        eventType: EVENT_TYPE,
      });
      await UserNotificationSettingService.sendUserNotification(
        notificationFor(person),
      );
    }

    await settle();
    const sentEachOnTheirOwn: Array<string> = sentInOrder();

    sent.length = 0;
    reads.length = 0;
    seeded.length = 0;

    await seedAndTellInOnePass(build());

    // Exactly what each was sent before, a leaver nothing.
    expect(sentInOrder()).toEqual(sentEachOnTheirOwn);
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
      "owner3@example.com",
      "owner4@example.com",
      "owner5@example.com",
    ]);

    // Counted on their own: the three the read for everybody found nothing of.
    expect(readsOf("settingCounts")).toHaveLength(3);
    expect(seeded).toEqual(
      [2, 4, 6].map((index: number): string => {
        return ownerId(index).toString();
      }),
    );
  });

  test("a setting another server made since the read for everybody is found, not made a second time", async () => {
    const made: Array<User> = [
      addOwner(tables, 1, { hasSetting: false }),
      addOwner(tables, 2, { hasSetting: false }),
    ];
    const seeded: Array<string> = seedSettingsAsTheJobsDo();

    await SharedReads.newPass({
      people: made.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      for (const person of made) {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: person.id!,
          projectId: PROJECT_ID,
          eventType: EVENT_TYPE,
        });
        await UserNotificationSettingService.sendUserNotification(
          notificationFor(person),
        );

        if (person === made[0]) {
          // Owner 2's, with SMS on: made elsewhere while owner 1 was told.
          tables.settings.push({
            _id: rowId(),
            userId: ownerId(2).toString(),
            projectId: PROJECT_ID.toString(),
            eventType: EVENT_TYPE,
            alertByEmail: true,
            alertBySMS: true,
          });
        }
      }
    });
    await settle();

    expect(seeded).toEqual([ownerId(1).toString()]);
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
    ]);
    // Told as the setting another server made says.
    expect(
      sent.filter((one: Sent): boolean => {
        return one.channel === "sms";
      }),
    ).toHaveLength(1);
  });

  /*
   * And one another server made after everybody's settings were read - as
   * a person who had one was told - is the one its person is told by.
   * Their own count finds it, so their notification reads their own
   * setting too. Handed the read for everybody's none of theirs, they were
   * not told, where on their own they were.
   */
  test("REGRESSION: a setting another server made after everybody's settings were read is the one its person is told by", async () => {
    const build: () => Array<User> = (): Array<User> => {
      nextRowNumber = 0;
      tables = emptyTables();

      return [
        // Has one: their notification reads everybody's settings.
        addOwner(tables, 1),
        addOwner(tables, 2, { hasSetting: false }),
      ];
    };

    const seedAndTellEach: (people: Array<User>) => Promise<void> = async (
      people: Array<User>,
    ): Promise<void> => {
      for (const person of people) {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: person.id!,
          projectId: PROJECT_ID,
          eventType: EVENT_TYPE,
        });
        await UserNotificationSettingService.sendUserNotification(
          notificationFor(person),
        );

        if (person === people[0]) {
          // Owner 2's, email and SMS on: made elsewhere as owner 1 was told.
          tables.settings.push({
            _id: rowId(),
            userId: ownerId(2).toString(),
            projectId: PROJECT_ID.toString(),
            eventType: EVENT_TYPE,
            alertByEmail: true,
            alertBySMS: true,
          });
        }
      }
    };

    const seeded: Array<string> = seedSettingsAsTheJobsDo();

    // Each seeded and told on their own, as before.
    await seedAndTellEach(build());
    await settle();
    const sentEachOnTheirOwn: Array<string> = sentInOrder();

    sent.length = 0;
    reads.length = 0;

    const made: Array<User> = build();

    await SharedReads.newPass({
      people: made.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(async (): Promise<void> => {
      await seedAndTellEach(made);
    });
    await settle();

    // Everybody's were read as owner 1 was told, before owner 2's was made.
    expect(readsOf("settings")[0]).toEqual({
      table: "settings",
      isForEverybody: true,
      people: 2,
    });
    // Found, not made a second time, and what each was sent on their own.
    expect(seeded).toEqual([]);
    expect(emailsSentTo()).toEqual([
      "owner1@example.com",
      "owner2@example.com",
    ]);
    expect(sentInOrder()).toEqual(sentEachOnTheirOwn);
  });

  test("a security case's seven events are each read once for everybody it tells, not once for each person", async () => {
    const securityCaseEvents: Array<NotificationSettingEventType> = [
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
      NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
    ];
    const seeded: Array<string> = seedSettingsAsTheJobsDo();
    const people: Array<User> = owners(10);

    for (const person of people) {
      for (const eventType of securityCaseEvents) {
        tables.settings.push({
          _id: rowId(),
          userId: person.id!.toString(),
          projectId: PROJECT_ID.toString(),
          eventType: eventType,
          alertByEmail: true,
          alertByPush: true,
        });
      }
    }

    // Seeded as SecurityCaseNotifications seeds the people it tells.
    const seedEveryone: () => Promise<void> = async (): Promise<void> => {
      for (const person of people) {
        await UserNotificationSettingService.addSecurityCaseNotificationSettings(
          person.id!,
          PROJECT_ID,
        );
      }
    };

    await seedEveryone();
    expect(readsOf("settingCounts")).toHaveLength(70);

    reads.length = 0;
    await SharedReads.newPass({
      people: people.map((user: User): ObjectID | null => {
        return user.id;
      }),
    }).run(seedEveryone);

    expect(readsOf("settingCounts")).toHaveLength(0);
    expect(readsOf("settings")).toHaveLength(7);
    expect(
      readsOf("settings").every((read: ReadMade): boolean => {
        return read.isForEverybody && read.people === 10;
      }),
    ).toBe(true);
    expect(seeded).toEqual([]);
  });

  test("outside a delivery's pass, a notification reads as it always did", async () => {
    const owner: User = owners(1)[0]!;

    await UserNotificationSettingService.sendUserNotification(
      notificationFor(owner),
    );
    await settle();

    expect(SharedReads.isSharing()).toBe(false);
    expect(
      reads.filter((read: ReadMade): boolean => {
        return read.isForEverybody;
      }),
    ).toEqual([]);
    expect(UserNotificationSettingService.findOneBy).toHaveBeenCalledTimes(1);
  });

  /*
   * THE ON-CALL NOTICES TELL EACH PERSON WHAT THEY WERE TOLD ON THEIR OWN
   * (#12689).
   *
   * The on-call notices that tell several people at once - a team added to
   * or taken off an escalation rule, a rule's people and schedules taken off
   * with it, those who leave a team, the shift reminders a tick or a change
   * sends - now tell them in one pass that names them, each pass its own
   * event's. A shift reminder asks first whether its person has a setting
   * for it at all (hasNotificationSetting), read for everybody too. Here,
   * with people some of whom have no setting for one of the events, and one
   * who left the project:
   *
   *   - everybody is sent exactly what they were sent when each read their
   *     own, and the reminder's question has the same answers;
   *   - the leave notices, through tellLeft itself, likewise, and each table
   *     is read once where each leaver read it once each;
   *   - 30 people reminded at once read each table once, as 3 do, and whether
   *     each has a setting is one read, not 30;
   *   - a setting another server makes after everybody's were read is found
   *     by its person's own count, and their reminder is sent as it says.
   */
  describe("the on-call notices tell each person what they were told on their own (#12689)", () => {
    const ADDED: NotificationSettingEventType =
      NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY;
    const REMOVED: NotificationSettingEventType =
      NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY;
    const STARTS: NotificationSettingEventType =
      NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS;
    const ON_CALL_EVENTS: Array<NotificationSettingEventType> = [
      ADDED,
      REMOVED,
      STARTS,
    ];
    const TEMPLATE_OF: Map<NotificationSettingEventType, EmailTemplateType> =
      new Map<NotificationSettingEventType, EmailTemplateType>([
        [ADDED, EmailTemplateType.UserAddedToOnCallPolicy],
        [REMOVED, EmailTemplateType.UserRemovedFromOnCallPolicy],
        [STARTS, EmailTemplateType.UserOnCallShiftReminder],
      ]);
    const POLICY_ID: ObjectID = new ObjectID(
      "e0000000-0000-4000-8000-00000000000e",
    );
    const RULE_ID: ObjectID = new ObjectID(
      "e1000000-0000-4000-8000-00000000000e",
    );
    const TEAM_ID: ObjectID = new ObjectID(
      "e2000000-0000-4000-8000-00000000000e",
    );

    function startOver(): void {
      nextRowNumber = 0;
      tables = emptyTables();
      reads.length = 0;
      sent.length = 0;
      twilioReads.length = 0;
      customChannelReads = 0;
      projectReads = 0;
    }

    /*
     * Someone with every method, and a setting - every channel on, but
     * `channels` - for each on-call event but those `without` one.
     */
    function addPerson(
      index: number,
      options: {
        isMember?: boolean | undefined;
        without?: Array<NotificationSettingEventType> | undefined;
        channels?: Partial<Record<string, boolean>> | undefined;
      } = {},
    ): User {
      const user: User = addOwner(tables, index, {
        isMember: options.isMember,
        hasSetting: false,
      });

      for (const eventType of ON_CALL_EVENTS) {
        if ((options.without || []).includes(eventType)) {
          continue;
        }

        tables.settings.push({
          _id: rowId(),
          userId: user.id!.toString(),
          projectId: PROJECT_ID.toString(),
          eventType: eventType,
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
          alertByCustomChannel: true,
          ...(options.channels || {}),
        });
      }

      return user;
    }

    // People as they come: a channel off, a setting missing, one who left.
    function mix(): Array<User> {
      startOver();

      return [
        addPerson(1),
        addPerson(2),
        addPerson(3, { channels: { alertBySMS: false, alertBySlack: false } }),
        // Never set anything up for being added, nor for their shifts.
        addPerson(4, { without: [ADDED, STARTS] }),
        // Left the project: their rows are still there.
        addPerson(5, { isMember: false }),
        // Turned off being told they were removed: no setting for it.
        addPerson(6, { without: [REMOVED] }),
      ];
    }

    // What an on-call notice of `eventType` sends one person, as its site composes it.
    function onCallNotificationFor(
      user: User,
      eventType: NotificationSettingEventType,
    ): Parameters<
      typeof UserNotificationSettingService.sendUserNotification
    >[0] {
      const what: string =
        eventType === ADDED
          ? "You have been added to the on-call policy Payments for team Platform"
          : eventType === REMOVED
            ? "You have been removed from the on-call policy Payments for team Platform"
            : "Your on-call shift on Primary for Payments starts in 1 hour";

      return {
        userId: user.id!,
        projectId: PROJECT_ID,
        eventType: eventType,
        emailEnvelope: {
          templateType: TEMPLATE_OF.get(eventType)!,
          vars: { onCallPolicyName: "Payments" },
          subject: what,
          isSubjectLiteral: true,
        } as unknown as EmailEnvelope,
        smsMessage: { message: `${what}.` } as SMSMessage,
        callRequestMessage: {
          data: [{ sayMessage: `This is a message from OneUptime. ${what}.` }],
        } as unknown as CallRequestMessage,
        pushNotificationMessage: {
          title: "On-call",
          body: what,
        } as PushNotificationMessage,
        whatsAppMessage: {
          templateKey: "oneuptime_on_call_notice",
          templateVariables: { on_call_policy_name: "Payments" },
        } as unknown as WhatsAppMessagePayload,
        onCallPolicyId: POLICY_ID,
        onCallPolicyEscalationRuleId: RULE_ID,
      };
    }

    // As before #12689: everybody in the loop reads their own, in no pass.
    async function withoutPasses(work: () => Promise<void>): Promise<void> {
      const newPass: SpyInstance<typeof SharedReads.newPass> = jest
        .spyOn(SharedReads, "newPass")
        .mockImplementation((): SharedReadsPass => {
          return {
            run: <T>(inner: () => Promise<T>): Promise<T> => {
              return inner();
            },
          } as unknown as SharedReadsPass;
        });

      try {
        await work();
      } finally {
        newPass.mockRestore();
      }
    }

    /*
     * Each event told to everybody, as its loop tells them: a team added,
     * then taken off, then their shifts about to start - a reminder sent
     * after asking whether its person has a setting for it, as the runner
     * asks. In one pass for each event that names everybody, or each on
     * their own. Answers what each reminder's question was answered.
     */
    async function tellEveryEvent(
      people: Array<User>,
      isInOnePass: boolean,
      afterReminding?: (person: User) => void,
    ): Promise<Array<string>> {
      const answers: Array<string> = [];
      const inItsPass: (work: () => Promise<void>) => Promise<void> = async (
        work: () => Promise<void>,
      ): Promise<void> => {
        if (!isInOnePass) {
          await work();
          return;
        }

        await SharedReads.newPass({
          people: people.map((user: User): ObjectID | null => {
            return user.id;
          }),
        }).run(work);
      };

      for (const eventType of [ADDED, REMOVED]) {
        await inItsPass(async (): Promise<void> => {
          for (const person of people) {
            await UserNotificationSettingService.sendUserNotification(
              onCallNotificationFor(person, eventType),
            );
          }
        });
      }

      await inItsPass(async (): Promise<void> => {
        for (const person of people) {
          const hasSetting: boolean =
            await UserNotificationSettingService.hasNotificationSetting({
              userId: person.id!,
              projectId: PROJECT_ID,
              eventType: STARTS,
            });

          answers.push(`${person.id!.toString()} ${hasSetting}`);

          await UserNotificationSettingService.sendUserNotification(
            onCallNotificationFor(person, STARTS),
          );

          if (afterReminding) {
            afterReminding(person);
          }
        }
      });

      await settle();

      return answers;
    }

    function subjectsSentTo(index: number): Array<string> {
      const address: string = `owner${index}@example.com`;

      return sent
        .filter((one: Sent): boolean => {
          return one.channel === "email" && emailAddressOf(one) === address;
        })
        .map((one: Sent): string => {
          return (one.what as Array<{ subject: string }>)[0]!.subject;
        })
        .sort();
    }

    test("everybody told of a team added, of it taken off and of a shift about to start is sent in one pass each what they were sent reading their own", async () => {
      seedSettingsAsTheJobsDo();

      const eachOnTheirOwnAnswers: Array<string> = await tellEveryEvent(
        mix(),
        false,
      );
      const eachOnTheirOwn: Array<string> = sentInOrder();

      const inOnePassAnswers: Array<string> = await tellEveryEvent(mix(), true);

      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      expect(inOnePassAnswers).toEqual(eachOnTheirOwnAnswers);

      // Each of the three passes read everybody's setting for its event once.
      expect(
        readsOf("settings").every((read: ReadMade): boolean => {
          return read.isForEverybody && read.people === 6;
        }),
      ).toBe(true);
      // The question, then the setting, for the reminder: 4 in all.
      expect(readsOf("settings")).toHaveLength(4);
      // Counted on their own: only person 4, of whom it found none.
      expect(readsOf("settingCounts")).toHaveLength(1);
      expect(inOnePassAnswers).toEqual(
        [1, 2, 3, 4, 5, 6].map((index: number): string => {
          return `${ownerId(index).toString()} ${index !== 4}`;
        }),
      );

      // Somebody who left is told nothing; nor of an event they have no setting for.
      expect(subjectsSentTo(5)).toEqual([]);
      expect(subjectsSentTo(4)).toEqual([
        "You have been removed from the on-call policy Payments for team Platform",
      ]);
      expect(subjectsSentTo(6)).toEqual([
        "You have been added to the on-call policy Payments for team Platform",
        "Your on-call shift on Primary for Payments starts in 1 hour",
      ]);
      expect(subjectsSentTo(1)).toHaveLength(3);
    });

    test("REGRESSION: people leaving a team are told through tellLeft in one pass what each was told on their own, each table read once instead of once each", async () => {
      const teamRow: OnCallDutyPolicyEscalationRuleTeam =
        new OnCallDutyPolicyEscalationRuleTeam();
      teamRow.projectId = PROJECT_ID;
      teamRow.teamId = TEAM_ID;
      teamRow.onCallDutyPolicyId = POLICY_ID;
      teamRow.onCallDutyPolicyEscalationRuleId = RULE_ID;

      const ruleRow: OnCallDutyPolicyEscalationRule =
        new OnCallDutyPolicyEscalationRule();
      ruleRow._id = RULE_ID.toString();
      ruleRow.name = "Level 1";
      ruleRow.order = 1;
      ruleRow.onCallDutyPolicyId = POLICY_ID;
      ruleRow.onCallDutyPolicy = { name: "Payments" } as never;

      jest
        .spyOn(OnCallDutyPolicyEscalationRuleService, "findBy")
        .mockResolvedValue([ruleRow] as never);
      // Nothing else on the policy pages any of them.
      jest
        .spyOn(EscalationRuleReach, "readPolicyPathsOfPerson")
        .mockResolvedValue(new Map() as never);
      jest
        .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
        .mockResolvedValue(
          URL.fromString("https://oneuptime.example/on-call/payments"),
        );

      const tellThemTheyLeft: (people: Array<User>) => Promise<void> = async (
        people: Array<User>,
      ): Promise<void> => {
        /*
         * Read before person 5 left the project: named in the pass, they are
         * told nothing, as on their own - only a member's setting is read.
         */
        jest.spyOn(ProjectMembership, "getMemberUserIds").mockResolvedValue(
          new Set<string>(
            people.map((user: User): string => {
              return user.id!.toString().toLowerCase();
            }),
          ) as never,
        );

        await OnCallLeaveNotices.tellLeft({
          projectId: PROJECT_ID,
          leavers: people.map((user: User): OnCallLeaver => {
            return { userId: user.id!, teamIds: [TEAM_ID] };
          }),
          teamsLeft: {
            teamRows: [teamRow],
            teamNames: new Map<string, string>([
              [TEAM_ID.toString().toLowerCase(), "Platform"],
            ]),
          },
        });
        await settle();
      };

      await withoutPasses(async (): Promise<void> => {
        await tellThemTheyLeft(mix());
      });
      const eachOnTheirOwn: Array<string> = sentInOrder();
      const readOnTheirOwn: Record<string, number> = readCounts();

      const people: Array<User> = mix();
      await tellThemTheyLeft(people);

      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      // Told: every leaver but the one who left the project, and the one with no setting.
      expect(
        [1, 2, 3, 4, 5, 6].filter((index: number): boolean => {
          return subjectsSentTo(index).length > 0;
        }),
      ).toEqual([1, 2, 3, 4]);

      // Once for everybody, where each leaver read their own.
      expect(readOnTheirOwn["settings"]).toBe(6);
      expect(readOnTheirOwn["emails"]).toBe(4);
      expect(readCounts()["settings"]).toBe(1);
      expect(readCounts()["emails"]).toBe(1);
      expect(
        reads.filter((read: ReadMade): boolean => {
          return !read.isForEverybody;
        }),
      ).toEqual([]);
      expect(readsOf("settings")[0]!.people).toBe(people.length);
    });

    test("30 people reminded of a shift in one pass read each table once, as 3 do - whether each has a setting too; each on their own, 30 times", async () => {
      seedSettingsAsTheJobsDo();

      const remind: (
        people: Array<User>,
        isInOnePass: boolean,
      ) => Promise<void> = async (
        people: Array<User>,
        isInOnePass: boolean,
      ): Promise<void> => {
        const remindEach: () => Promise<void> = async (): Promise<void> => {
          for (const person of people) {
            await UserNotificationSettingService.hasNotificationSetting({
              userId: person.id!,
              projectId: PROJECT_ID,
              eventType: STARTS,
            });
            await UserNotificationSettingService.sendUserNotification(
              onCallNotificationFor(person, STARTS),
            );
          }
        };

        if (isInOnePass) {
          await SharedReads.newPass({
            people: people.map((user: User): ObjectID | null => {
              return user.id;
            }),
          }).run(remindEach);
        } else {
          await remindEach();
        }

        await settle();
      };

      const counted: Array<Record<string, number>> = [];

      for (const count of [3, 30]) {
        startOver();
        const people: Array<User> = [];

        for (let index: number = 1; index <= count; index++) {
          people.push(addPerson(index));
        }

        await remind(people, true);

        expect(
          reads.filter((read: ReadMade): boolean => {
            return !read.isForEverybody;
          }),
        ).toEqual([]);
        expect(
          sent.filter((one: Sent): boolean => {
            return one.channel === "email";
          }),
        ).toHaveLength(count);

        counted.push(readCounts());
      }

      expect(counted[1]).toEqual(counted[0]);
      // Whether each has a setting, then the setting: each read once.
      expect(counted[1]!["settings"]).toBe(2);
      expect(counted[1]!["settingCounts"]).toBeUndefined();

      startOver();
      const people: Array<User> = [];

      for (let index: number = 1; index <= 30; index++) {
        people.push(addPerson(index));
      }

      await remind(people, false);

      expect(readCounts()["settingCounts"]).toBe(30);
      expect(readCounts()["settings"]).toBe(30);
      expect(readCounts()["emails"]).toBe(30);
    });

    test("a reminder's person whose setting another server made after everybody's were read is found by their own count, and reminded as it says, as on their own", async () => {
      seedSettingsAsTheJobsDo();

      const build: () => Array<User> = (): Array<User> => {
        startOver();

        // Person 2 has no setting for their shifts - until person 1 is reminded.
        return [addPerson(1), addPerson(2, { without: [STARTS] })];
      };

      const madeAfterTheFirst: (person: User) => void = (
        person: User,
      ): void => {
        if (person.id!.toString() !== ownerId(1).toString()) {
          return;
        }

        tables.settings.push({
          _id: rowId(),
          userId: ownerId(2).toString(),
          projectId: PROJECT_ID.toString(),
          eventType: STARTS,
          alertByEmail: true,
          alertBySMS: true,
        });
      };

      const eachOnTheirOwnAnswers: Array<string> = await tellEveryEvent(
        build(),
        false,
        madeAfterTheFirst,
      );
      const eachOnTheirOwn: Array<string> = sentInOrder();

      const inOnePassAnswers: Array<string> = await tellEveryEvent(
        build(),
        true,
        madeAfterTheFirst,
      );

      expect(inOnePassAnswers).toEqual(eachOnTheirOwnAnswers);
      expect(inOnePassAnswers).toEqual([
        `${ownerId(1).toString()} true`,
        `${ownerId(2).toString()} true`,
      ]);
      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      // Reminded by email and text, as the setting made for them says.
      expect(subjectsSentTo(2)).toContain(
        "Your on-call shift on Primary for Payments starts in 1 hour",
      );
      expect(
        sent.filter((one: Sent): boolean => {
          return (
            one.channel === "sms" &&
            JSON.stringify(one.what).includes("starts in 1 hour") &&
            JSON.stringify(one.what).includes("+15550000002")
          );
        }),
      ).toHaveLength(1);
    });
  });
});

describe("a project's chat connection is read once for a pass's direct messages (#12334)", () => {
  let getProjectAuth: SpyInstance<
    typeof WorkspaceProjectAuthTokenService.getProjectAuth
  >;

  beforeEach(() => {
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    getProjectAuth = jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuth")
      .mockResolvedValue({
        authToken: "xoxb-project-bot-token",
      } as unknown as WorkspaceProjectAuthToken);
    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
    jest
      .spyOn(SlackUtil, "sendDirectMessageToUser")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(WorkspaceNotificationLogService, "createWorkspaceLog")
      .mockResolvedValue({} as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function sendTwo(): Promise<void> {
    for (const workspaceUserId of ["U1", "U2"]) {
      await WorkspaceUserNotificationService.sendDirectMessageToUser({
        projectId: PROJECT_ID,
        workspaceType: WorkspaceType.Slack,
        workspaceUserId: workspaceUserId,
        messageBlocks: [
          {
            _type: "WorkspacePayloadMarkdown",
            text: "Checkout is down",
          } as WorkspacePayloadMarkdown,
        ],
      });
    }
  }

  test("inside a pass: once, and both messages go through it", async () => {
    await SharedReads.newPass({ people: [] }).run(sendTwo);

    expect(getProjectAuth).toHaveBeenCalledTimes(1);
    expect(SlackUtil.sendDirectMessageToUser).toHaveBeenCalledTimes(2);
    expect(
      (
        SlackUtil.sendDirectMessageToUser as unknown as SpyInstance<
          typeof SlackUtil.sendDirectMessageToUser
        >
      ).mock.calls.map(
        (
          call: Parameters<typeof SlackUtil.sendDirectMessageToUser>,
        ): string => {
          return call[0].authToken;
        },
      ),
    ).toEqual(["xoxb-project-bot-token", "xoxb-project-bot-token"]);
  });

  test("outside one: once a message, as before", async () => {
    await sendTwo();

    expect(getProjectAuth).toHaveBeenCalledTimes(2);
  });
});
