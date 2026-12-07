import CustomNotificationChannel from "../../../Models/DatabaseModels/CustomNotificationChannel";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../Models/DatabaseModels/Index";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleTeam from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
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
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import CallService from "../../../Server/Services/CallService";
import CustomNotificationChannelService from "../../../Server/Services/CustomNotificationChannelService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import MailService from "../../../Server/Services/MailService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import ProjectCallSMSConfigService from "../../../Server/Services/ProjectCallSMSConfigService";
import PushNotificationService from "../../../Server/Services/PushNotificationService";
import SmsService from "../../../Server/Services/SmsService";
import TelegramService from "../../../Server/Services/TelegramService";
import UserNotificationSettingService from "../../../Server/Services/UserNotificationSettingService";
import WebhookService from "../../../Server/Services/WebhookService";
import WhatsAppService from "../../../Server/Services/WhatsAppService";
import WorkspaceUserNotificationService from "../../../Server/Services/WorkspaceUserNotificationService";
import logger from "../../../Server/Utils/Logger";
import EscalationRuleReach from "../../../Server/Utils/OnCall/EscalationRuleReach";
import OnCallLeaveNotices, {
  OnCallLeaver,
} from "../../../Server/Utils/OnCall/OnCallLeaveNotices";
import SharedReads, {
  SharedReadsPass,
} from "../../../Server/Utils/SharedReads";
import { OwnerNotificationDelivery } from "../../../Server/Utils/Notification/OwnerNotificationDeliveries";
import URL from "../../../Types/API/URL";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import TwilioConfig from "../../../Types/CallAndSMS/TwilioConfig";
import OneUptimeDate from "../../../Types/Date";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import { OwnerNotificationKind } from "../../../Types/Notification/OwnerNotificationDelivery";
import RollupCategory from "../../../Types/NotificationSetting/NotificationEmailRollupCategory";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SMSMessage } from "../../../Types/SMS/SMS";
import { WhatsAppMessagePayload } from "../../../Types/WhatsApp/WhatsAppMessage";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource, EntityMetadata, QueryRunner, Table } from "typeorm";

/*
 * A NOTIFICATION'S OWNERS READ WHAT IS THEIRS ONCE, ON POSTGRES (#12334).
 *
 * Each owner of a record is told through OwnerNotificationDelivery.tell,
 * and each owner's sendUserNotification read their setting for the event
 * and, for each channel it turns on, their verified methods: a statement
 * per owner and channel. tell() now sends inside one pass that names every
 * owner, and each of those reads is one statement for all of them.
 *
 * Only a database shows that the statements for everybody say what each
 * owner's own said:
 *
 *   - the setting read once for 30 owners finds each member's row - the
 *     membership condition riding on it holds for every one of them, so an
 *     invitee who has not accepted, a member whose membership was deleted
 *     and another project's member are found as their own reads find them:
 *     not at all;
 *   - each table of methods is read once - a SELECT naming it - for 30
 *     owners as for 3, where each owner reading their own read it 30 times;
 *   - every owner is sent exactly what they were sent when each read their
 *     own, to the same verified addresses, numbers and accounts;
 *   - the burst rollup's grouped count counts what each address's own count
 *     counts - this category, inside the window - so it holds back exactly
 *     the same emails, and writes the same rows;
 *   - people a notice seeds and tells in one pass (#12603) - an SLA
 *     breach's owners, a security case's people - are read in one SELECT
 *     for whether each has a setting for the event, which finds what each
 *     one's own count found, so the same settings are made, for the same
 *     people, and everybody is sent the same - also a person whose setting
 *     another server inserts as an earlier person is told.
 *
 * Opt in with RUN_POSTGRES_OWNER_NOTIFICATION_READS_TESTS=true. Any
 * Postgres serves: the suite makes a schema of its own, builds the tables
 * the notification reads as their models make them (no foreign keys), and
 * drops it. Credentials from DATABASE_USERNAME / DATABASE_PASSWORD,
 * database from DATABASE_NAME, endpoint from
 * OWNER_NOTIFICATION_READS_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_OWNER_NOTIFICATION_READS_TESTS"] === "true"
    ? describe
    : describe.skip;

type ModelType = new () => DatabaseBaseModel;

// The tables a notification reads, and those its rows are checked against.
const MODELS: Array<ModelType> = [
  TeamMember,
  UserNotificationSetting,
  UserEmail,
  UserSMS,
  UserCall,
  UserWhatsApp,
  UserTelegram,
  UserSlack,
  UserMicrosoftTeams,
  UserMattermost,
  UserWebhook,
  UserPush,
  UserNotificationEmailRollupItem,
  UserNotificationEmailRollupSetting,
];

// Each table of a person's methods, by the column a message names.
const METHOD_TABLES: Array<{ table: string; columns: string }> = [
  { table: "UserEmail", columns: "email" },
  { table: "UserSMS", columns: "phone" },
  { table: "UserCall", columns: "phone" },
  { table: "UserWhatsApp", columns: "phone" },
  { table: "UserTelegram", columns: "telegramChatId" },
  { table: "UserSlack", columns: "slackUserId" },
  { table: "UserMicrosoftTeams", columns: "microsoftTeamsUserId" },
  { table: "UserMattermost", columns: "mattermostUserId" },
  { table: "UserPush", columns: "deviceToken" },
];

const EVENT_TYPE: NotificationSettingEventType =
  NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION;

const TWILIO_FOR_SMS: TwilioConfig = {
  accountSid: "AC-sms",
} as unknown as TwilioConfig;
const TWILIO_FOR_CALLS: TwilioConfig = {
  accountSid: "AC-calls",
} as unknown as TwilioConfig;

interface Sent {
  channel: string;
  what: unknown;
}

describePostgres(
  "a notification's owners read what is theirs once, on Postgres (#12334)",
  () => {
    const schema: string = `owner_reads_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")}`;
    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const incidentId: ObjectID = ObjectID.generate();
    let database: DataSource;

    const madeTables: Array<string> = [];
    // The SELECTs sent while recording.
    let selects: Array<string> = [];
    let isRecording: boolean = false;
    let sent: Array<Sent> = [];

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
          const payload: Record<string, unknown> = what[0]![
            "payload"
          ] as Record<string, unknown>;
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

    /*
     * Lets the sends a notification does not wait for - a push reads the
     * person's devices first - go out: until nothing more is read or sent
     * for a while.
     */
    async function settle(): Promise<void> {
      let quietTurns: number = 0;
      let seen: number = -1;

      for (let turn: number = 0; turn < 200 && quietTurns < 5; turn++) {
        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 50);
        });

        const now: number = sent.length + selects.length;
        quietTurns = now === seen ? quietTurns + 1 : 0;
        seen = now;
      }
    }

    // The SELECTs reading `table`, wherever the schema is named.
    function selectsFrom(table: string): number {
      const reading: RegExp = new RegExp(`FROM\\s+("[^"]+"\\.)?"${table}"`);

      return selects.filter((statement: string): boolean => {
        return reading.test(statement);
      }).length;
    }

    function sentInOrder(): Array<string> {
      return sent
        .map((one: Sent): string => {
          return JSON.stringify(one);
        })
        .sort();
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["OWNER_NOTIFICATION_READS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["OWNER_NOTIFICATION_READS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database: process.env["DATABASE_NAME"] || "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
        logger: {
          logQuery: (query: string): void => {
            if (isRecording && query.trimStart().startsWith("SELECT")) {
              selects.push(query);
            }
          },
          logQueryError: (): void => {},
          logQuerySlow: (): void => {},
          logSchemaBuild: (): void => {},
          logMigration: (): void => {},
          log: (): void => {},
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      const runner: QueryRunner = database.createQueryRunner();

      try {
        for (const model of MODELS) {
          const metadata: EntityMetadata = database.getMetadata(model);
          const table: Table = Table.create(metadata, database.driver);

          table.foreignKeys = [];
          await runner.createTable(table, false, false, true);
          madeTables.push(metadata.tableName);
        }
      } finally {
        await runner.release();
      }

      // A fixture names only what the reads touch.
      for (const table of madeTables) {
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name <> '_id'`,
          [schema, table],
        );

        for (const column of columns) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }
    }, 180_000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);

      jest
        .spyOn(ProjectCallSMSConfigService, "getProjectDefaultTwilioConfig")
        .mockImplementation(
          async (
            _projectId: ObjectID | undefined,
            kind: TwilioMessageKind,
          ): Promise<TwilioConfig | undefined> => {
            return kind === TwilioMessageKind.SMS
              ? TWILIO_FOR_SMS
              : TWILIO_FOR_CALLS;
          },
        );
      jest
        .spyOn(CustomNotificationChannelService, "getChannelsThatAreOn")
        .mockResolvedValue([] as Array<CustomNotificationChannel>);
      jest
        .spyOn(GlobalConfigService, "getPushNotificationsTurnedOff")
        .mockResolvedValue(false);

      sent = [];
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

      await empty();
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    async function empty(): Promise<void> {
      await database.query(
        madeTables
          .map((table: string): string => {
            return `DELETE FROM "${schema}"."${table}";`;
          })
          .join(" "),
      );
    }

    async function insert(
      table: string,
      values: Record<string, unknown>,
    ): Promise<void> {
      const columns: Array<string> = ["_id", ...Object.keys(values)];
      const parameters: Array<unknown> = [
        ObjectID.generate().toString(),
        ...Object.values(values),
      ];

      await database.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${parameters
          .map((_value: unknown, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        parameters,
      );
    }

    // How a person stands in the project, and what they have set up.
    type Standing = "member" | "invited" | "membershipDeleted" | "otherProject";

    async function addPerson(
      index: number,
      standing: Standing = "member",
      hasSetting: boolean = true,
    ): Promise<User> {
      const userId: ObjectID = new ObjectID(
        `10000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
      );
      const user: User = new User();
      user.id = userId;

      await insert("TeamMember", {
        projectId: (standing === "otherProject"
          ? otherProjectId
          : projectId
        ).toString(),
        userId: userId.toString(),
        hasAcceptedInvitation: standing !== "invited",
        ...(standing === "membershipDeleted" ? { deletedAt: new Date() } : {}),
      });

      if (hasSetting) {
        await insert("UserNotificationSetting", {
          projectId: projectId.toString(),
          userId: userId.toString(),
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
          alertByCustomChannel: false,
        });
      }

      // Another event's setting, and another project's: never read for this one.
      await insert("UserNotificationSetting", {
        projectId: projectId.toString(),
        userId: userId.toString(),
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION,
        alertByEmail: true,
      });

      const number: string = `+1555${index.toString().padStart(7, "0")}`;

      for (const isVerified of [true, false]) {
        const prefix: string = isVerified ? "" : "unverified-";

        await insert("UserEmail", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          email: `${prefix}owner${index}@example.com`,
          isVerified: isVerified,
        });

        for (const table of ["UserSMS", "UserCall", "UserWhatsApp"]) {
          await insert(table, {
            projectId: projectId.toString(),
            userId: userId.toString(),
            phone: isVerified
              ? number
              : `+1666${index.toString().padStart(7, "0")}`,
            isVerified: isVerified,
          });
        }

        await insert("UserTelegram", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          telegramChatId: `${prefix}chat-${index}`,
          isVerified: isVerified,
        });
        await insert("UserSlack", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          slackUserId: `${prefix}U${index}`,
          isVerified: isVerified,
        });
        await insert("UserMicrosoftTeams", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          microsoftTeamsUserId: `${prefix}teams-${index}`,
          isVerified: isVerified,
        });
        await insert("UserMattermost", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          mattermostUserId: `${prefix}mattermost-${index}`,
          isVerified: isVerified,
        });
        await insert("UserPush", {
          projectId: projectId.toString(),
          userId: userId.toString(),
          deviceToken: `${prefix}token-${index}`,
          deviceType: "web",
          deviceName: `Laptop ${index}`,
          isVerified: isVerified,
        });
      }

      // Another project's email: never theirs in this one.
      await insert("UserEmail", {
        projectId: otherProjectId.toString(),
        userId: userId.toString(),
        email: `elsewhere${index}@example.com`,
        isVerified: true,
      });

      await insert("UserWebhook", {
        projectId: projectId.toString(),
        userId: userId.toString(),
        webhookUrl: `https://hooks.example.com/${index}`,
        secret: `secret-${index}`,
        name: `Hook ${index}`,
      });

      return user;
    }

    // Rollup items already in the window - and some that are not - for owner `index`.
    async function addRollupItems(data: {
      index: number;
      inTheWindow: number;
      beforeTheWindow?: number | undefined;
      ofAnotherCategory?: number | undefined;
    }): Promise<void> {
      const userId: string = `10000000-0000-4000-8000-${data.index
        .toString()
        .padStart(12, "0")}`;
      const rows: Array<{ createdAt: Date; rollupCategory: RollupCategory }> =
        [];

      for (let item: number = 0; item < data.inTheWindow; item++) {
        rows.push({
          createdAt: OneUptimeDate.addRemoveMinutes(
            OneUptimeDate.getCurrentDate(),
            -5,
          ),
          rollupCategory: RollupCategory.Incidents,
        });
      }

      for (let item: number = 0; item < (data.beforeTheWindow || 0); item++) {
        rows.push({
          createdAt: OneUptimeDate.addRemoveMinutes(
            OneUptimeDate.getCurrentDate(),
            -45,
          ),
          rollupCategory: RollupCategory.Incidents,
        });
      }

      for (let item: number = 0; item < (data.ofAnotherCategory || 0); item++) {
        rows.push({
          createdAt: OneUptimeDate.getCurrentDate(),
          rollupCategory: RollupCategory.Alerts,
        });
      }

      for (const row of rows) {
        await insert("UserNotificationEmailRollupItem", {
          projectId: projectId.toString(),
          userId: userId,
          toEmail: `owner${data.index}@example.com`,
          eventType: EVENT_TYPE,
          rollupCategory: row.rollupCategory,
          subject: "Earlier",
          createdAt: row.createdAt,
          sentAt: row.createdAt,
        });
      }
    }

    function notificationFor(
      user: User,
    ): Parameters<
      typeof UserNotificationSettingService.sendUserNotification
    >[0] {
      return {
        userId: user.id!,
        projectId: projectId,
        eventType: EVENT_TYPE,
        emailEnvelope: {
          subject: "[New Incident #7] - Checkout is down",
          templateType: EmailTemplateType.IncidentOwnerResourceCreated,
          vars: { incidentTitle: "Checkout is down" },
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
        incidentId: incidentId,
      };
    }

    async function tellEachOnTheirOwn(people: Array<User>): Promise<void> {
      selects = [];
      isRecording = true;

      try {
        for (const person of people) {
          await UserNotificationSettingService.sendUserNotification(
            notificationFor(person),
          );
        }

        await settle();
      } finally {
        isRecording = false;
      }
    }

    async function tellThroughADelivery(people: Array<User>): Promise<void> {
      const delivery: OwnerNotificationDelivery = new OwnerNotificationDelivery(
        {
          notification: {
            kind: OwnerNotificationKind.IncidentCreated,
            projectId: projectId,
            resourceId: incidentId,
            eventId: incidentId,
            occurrence: 1,
          },
          isProjectOwners: false,
          owners: people.map((user: User): { user: User; rowId: null } => {
            return { user: user, rowId: null };
          }),
          toldEarlier: [],
        },
      );

      selects = [];
      isRecording = true;

      try {
        for (const person of people) {
          expect(
            await delivery.tell(person, async (): Promise<void> => {
              await UserNotificationSettingService.sendUserNotification(
                notificationFor(person),
              );
            }),
          ).toBe(true);
        }

        await settle();
      } finally {
        isRecording = false;
      }
    }

    async function addOwners(
      count: number,
      from: number = 1,
    ): Promise<Array<User>> {
      const people: Array<User> = [];

      for (let index: number = from; index < from + count; index++) {
        people.push(await addPerson(index));
      }

      return people;
    }

    async function rollupRowsWritten(): Promise<Array<string>> {
      const rows: Array<{ userId: string; toEmail: string; sent: boolean }> =
        await database.query(
          `SELECT "userId"::text AS "userId", "toEmail", "sentAt" IS NOT NULL AS sent
           FROM "${schema}"."UserNotificationEmailRollupItem"
          WHERE "subject" <> 'Earlier'`,
        );

      return rows
        .map(
          (row: { userId: string; toEmail: string; sent: boolean }): string => {
            return `${row.userId} ${row.toEmail} ${row.sent ? "sent" : "held"}`;
          },
        )
        .sort();
    }

    /*
     * #12603: the notices that tell several people in a loop of their own
     * make sure each has a setting for the event as they tell them
     * (ensureSettingExistsForUser and the like), then send. They do it in
     * one pass that names everybody, or - as before - each on their own.
     * What another server does as each is told is `afterTelling`.
     */
    async function seedAndTell(
      people: Array<User>,
      isInOnePass: boolean,
      afterTelling?: (person: User) => Promise<void>,
    ): Promise<void> {
      const seedAndTellEach: () => Promise<void> = async (): Promise<void> => {
        for (const person of people) {
          await UserNotificationSettingService.ensureSettingExistsForUser({
            userId: person.id!,
            projectId: projectId,
            eventType: EVENT_TYPE,
          });
          await UserNotificationSettingService.sendUserNotification(
            notificationFor(person),
          );

          if (afterTelling) {
            await afterTelling(person);
          }
        }
      };

      selects = [];
      isRecording = true;

      try {
        if (isInOnePass) {
          await SharedReads.newPass({
            people: people.map((user: User): ObjectID | null => {
              return user.id;
            }),
          }).run(seedAndTellEach);
        } else {
          await seedAndTellEach();
        }

        await settle();
      } finally {
        isRecording = false;
      }
    }

    // The COUNTs of `table` sent while recording.
    function countsOf(table: string): number {
      const reading: RegExp = new RegExp(`FROM\\s+("[^"]+"\\.)?"${table}"`);
      const counting: RegExp = new RegExp("COUNT\\(", "i");

      return selects.filter((statement: string): boolean => {
        return counting.test(statement) && reading.test(statement);
      }).length;
    }

    // Everybody's setting for the event: whose, in which project, what it turns on.
    async function settingsOfTheEvent(): Promise<Array<string>> {
      const rows: Array<{
        userId: string;
        projectId: string;
        email: boolean | null;
        sms: boolean | null;
      }> = await database.query(
        `SELECT "userId"::text AS "userId", "projectId"::text AS "projectId",
                "alertByEmail" AS email, "alertBySMS" AS sms
           FROM "${schema}"."UserNotificationSetting"
          WHERE "eventType" = $1`,
        [EVENT_TYPE],
      );

      return rows
        .map(
          (row: {
            userId: string;
            projectId: string;
            email: boolean | null;
            sms: boolean | null;
          }): string => {
            return `${row.userId} ${row.projectId} email:${Boolean(row.email)} sms:${Boolean(row.sms)}`;
          },
        )
        .sort();
    }

    test("30 owners read each table in one SELECT, as 3 do; each on their own, 30", async () => {
      const thirty: Array<User> = await addOwners(30);

      await tellEachOnTheirOwn(thirty);

      expect(selectsFrom("UserNotificationSetting")).toBe(30);
      for (const method of METHOD_TABLES) {
        expect({
          table: method.table,
          selects: selectsFrom(method.table),
        }).toEqual({ table: method.table, selects: 30 });
      }
      expect(selectsFrom("UserNotificationEmailRollupItem")).toBe(30);

      await empty();
      sent = [];
      const again: Array<User> = await addOwners(30);

      await tellThroughADelivery(again);

      const readsForThirty: Record<string, number> = {};

      for (const table of [
        "UserNotificationSetting",
        "UserWebhook",
        "UserNotificationEmailRollupItem",
        ...METHOD_TABLES.map((method: { table: string }): string => {
          return method.table;
        }),
      ]) {
        readsForThirty[table] = selectsFrom(table);
        expect({ table: table, selects: selectsFrom(table) }).toEqual({
          table: table,
          selects: 1,
        });
      }

      // Everybody reached on every channel, once each.
      expect(
        sent.filter((one: Sent): boolean => {
          return one.channel === "email";
        }),
      ).toHaveLength(30);

      // 3 owners read as much as 30.
      await empty();
      const three: Array<User> = await addOwners(3, 100);

      await tellThroughADelivery(three);

      for (const table of Object.keys(readsForThirty)) {
        expect({ table: table, selects: selectsFrom(table) }).toEqual({
          table: table,
          selects: readsForThirty[table],
        });
      }
    }, 120_000);

    test("every owner is sent what their own reads sent them; nobody who is not a member is sent anything", async () => {
      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();
        const people: Array<User> = await addOwners(6);

        people.push(await addPerson(7, "invited"));
        people.push(await addPerson(8, "membershipDeleted"));
        people.push(await addPerson(9, "otherProject"));

        return people;
      };

      await tellEachOnTheirOwn(await build());
      const eachOnTheirOwn: Array<string> = sentInOrder();

      sent = [];
      await tellThroughADelivery(await build());

      expect(sentInOrder()).toEqual(eachOnTheirOwn);

      // Only the members were reached, each to their verified addresses only.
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
        "owner4@example.com",
        "owner5@example.com",
        "owner6@example.com",
      ]);
      expect(
        sent.filter((one: Sent): boolean => {
          return one.channel === "chat";
        }),
      ).toHaveLength(18);
    }, 120_000);

    test("the grouped rollup count counts what each address's own count counts, and holds back the same emails", async () => {
      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();
        const people: Array<User> = await addOwners(5);

        // Under the threshold, counting only this category inside the window.
        await addRollupItems({
          index: 1,
          inTheWindow: 3,
          beforeTheWindow: 5,
          ofAnotherCategory: 5,
        });
        // At it.
        await addRollupItems({ index: 2, inTheWindow: 4 });
        // At it, and opted out of rollup.
        await addRollupItems({ index: 3, inTheWindow: 6 });
        await insert("UserNotificationEmailRollupSetting", {
          projectId: projectId.toString(),
          userId: "10000000-0000-4000-8000-000000000003",
          isEnabled: false,
        });
        // Owner 4 just under, owner 5 nothing.
        await addRollupItems({ index: 4, inTheWindow: 3 });

        return people;
      };

      await tellEachOnTheirOwn(await build());
      const emailsEachOnTheirOwn: Array<string> = sentInOrder().filter(
        (one: string): boolean => {
          return one.startsWith('{"channel":"email"');
        },
      );
      const rowsEachOnTheirOwn: Array<string> = await rollupRowsWritten();

      expect(rowsEachOnTheirOwn).toEqual([
        "10000000-0000-4000-8000-000000000001 owner1@example.com sent",
        "10000000-0000-4000-8000-000000000002 owner2@example.com held",
        "10000000-0000-4000-8000-000000000003 owner3@example.com sent",
        "10000000-0000-4000-8000-000000000004 owner4@example.com sent",
        "10000000-0000-4000-8000-000000000005 owner5@example.com sent",
      ]);

      sent = [];
      await tellThroughADelivery(await build());

      expect(
        sentInOrder().filter((one: string): boolean => {
          return one.startsWith('{"channel":"email"');
        }),
      ).toEqual(emailsEachOnTheirOwn);
      expect(await rollupRowsWritten()).toEqual(rowsEachOnTheirOwn);
      expect(selectsFrom("UserNotificationEmailRollupItem")).toBe(1);
      expect(selectsFrom("UserNotificationEmailRollupSetting")).toBe(1);
    }, 120_000);

    test("people seeded and told in one pass: whether each has a setting is one SELECT, for 30 as for 3; each on their own, a COUNT each (#12603)", async () => {
      await seedAndTell(await addOwners(30), false);

      // Each: whether they have a setting, and the setting.
      expect(countsOf("UserNotificationSetting")).toBe(30);
      expect(selectsFrom("UserNotificationSetting")).toBe(60);

      await empty();
      sent = [];
      await seedAndTell(await addOwners(30), true);

      // Whether they have one, and the setting: a SELECT each, for all 30.
      expect(countsOf("UserNotificationSetting")).toBe(0);
      expect(selectsFrom("UserNotificationSetting")).toBe(2);
      expect(
        sent.filter((one: Sent): boolean => {
          return one.channel === "email";
        }),
      ).toHaveLength(30);

      await empty();
      await seedAndTell(await addOwners(3, 100), true);

      expect(selectsFrom("UserNotificationSetting")).toBe(2);
    }, 120_000);

    test("people seeded and told in one pass get the settings and the messages seeding and telling each on their own gave them (#12603)", async () => {
      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();
        const people: Array<User> = await addOwners(3);

        // Members with no setting for the event yet: theirs is made.
        people.push(await addPerson(4, "member", false));
        people.push(await addPerson(5, "member", false));
        // An invitee with one keeps it; one without gets one. Neither is told.
        people.push(await addPerson(6, "invited"));
        people.push(await addPerson(7, "invited", false));
        // A member of another project only: a setting is made, nothing sent.
        people.push(await addPerson(8, "otherProject", false));

        return people;
      };

      await seedAndTell(await build(), false);
      const sentEachOnTheirOwn: Array<string> = sentInOrder();
      const settingsEachOnTheirOwn: Array<string> = await settingsOfTheEvent();
      // A check each, and one more before each of the four settings made.
      expect(countsOf("UserNotificationSetting")).toBe(12);

      sent = [];
      await seedAndTell(await build(), true);

      expect(sentInOrder()).toEqual(sentEachOnTheirOwn);
      expect(await settingsOfTheEvent()).toEqual(settingsEachOnTheirOwn);
      // Everybody has one now, once: the seeded with email alone on.
      expect(settingsEachOnTheirOwn).toHaveLength(8);
      expect(
        settingsEachOnTheirOwn.filter((setting: string): boolean => {
          return setting.endsWith("email:true sms:false");
        }),
      ).toHaveLength(4);
      // Only the members were told, the seeded by email alone.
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
        "owner4@example.com",
        "owner5@example.com",
      ]);
      /*
       * Only the four the SELECT for everybody found no setting for counted
       * their own - and the check before each of theirs was made.
       */
      expect(countsOf("UserNotificationSetting")).toBe(8);
    }, 120_000);

    test("a setting another server makes after everybody's settings were read is the one its person is told by, and is not made again (#12603)", async () => {
      const first: string = "10000000-0000-4000-8000-000000000001";
      const second: string = "10000000-0000-4000-8000-000000000002";

      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();

        // Owner 1 has one: their notification reads everybody's settings.
        return [await addPerson(1), await addPerson(2, "member", false)];
      };

      // Owner 2's, email and SMS on: made by another server as owner 1 is told.
      const madeElsewhere: (person: User) => Promise<void> = async (
        person: User,
      ): Promise<void> => {
        if (person.id!.toString() === first) {
          await insert("UserNotificationSetting", {
            projectId: projectId.toString(),
            userId: second,
            eventType: EVENT_TYPE,
            alertByEmail: true,
            alertBySMS: true,
          });
        }
      };

      await seedAndTell(await build(), false, madeElsewhere);
      const sentEachOnTheirOwn: Array<string> = sentInOrder();
      const settingsEachOnTheirOwn: Array<string> = await settingsOfTheEvent();

      sent = [];
      await seedAndTell(await build(), true, madeElsewhere);

      expect(sentInOrder()).toEqual(sentEachOnTheirOwn);
      expect(await settingsOfTheEvent()).toEqual(settingsEachOnTheirOwn);
      // One each: owner 2's is the one made elsewhere.
      expect(settingsEachOnTheirOwn).toEqual([
        `${first} ${projectId.toString()} email:true sms:true`,
        `${second} ${projectId.toString()} email:true sms:true`,
      ]);
      // Both told, owner 2 by email and by SMS, as theirs says.
      expect(
        sent
          .filter((one: Sent): boolean => {
            return one.channel === "email";
          })
          .map((one: Sent): string => {
            return emailAddressOf(one);
          })
          .sort(),
      ).toEqual(["owner1@example.com", "owner2@example.com"]);
      expect(
        sent.filter((one: Sent): boolean => {
          return one.channel === "sms";
        }),
      ).toHaveLength(2);
    }, 120_000);

    /*
     * #12689: the on-call notices that tell several people at once - those
     * one delete takes out of a team, the shift reminders a tick sends -
     * tell them in one pass that names them. A reminder asks first whether
     * its person has a setting for it at all (hasNotificationSetting): one
     * SELECT for everybody, which finds what each one's own COUNT found.
     */
    const REMOVED: NotificationSettingEventType =
      NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY;
    const SHIFT_STARTS: NotificationSettingEventType =
      NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS;
    const onCallPolicyId: ObjectID = ObjectID.generate();
    const onCallRuleId: ObjectID = ObjectID.generate();
    const platformTeamId: ObjectID = ObjectID.generate();

    // Somebody with every method, and every channel on for each of `eventTypes`.
    async function addOnCallPerson(
      index: number,
      standing: Standing = "member",
      eventTypes: Array<NotificationSettingEventType> = [REMOVED, SHIFT_STARTS],
    ): Promise<User> {
      const user: User = await addPerson(index, standing, false);

      for (const eventType of eventTypes) {
        await insert("UserNotificationSetting", {
          projectId: projectId.toString(),
          userId: user.id!.toString(),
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
          alertByCustomChannel: false,
        });
      }

      return user;
    }

    async function addOnCallPeople(
      count: number,
      from: number = 1,
    ): Promise<Array<User>> {
      const people: Array<User> = [];

      for (let index: number = from; index < from + count; index++) {
        people.push(await addOnCallPerson(index));
      }

      return people;
    }

    function emailsSent(): Array<string> {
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
     * The people one delete took out of team Platform, told through
     * tellLeft: a rule of the policy Payments named the team, and nothing
     * else on the policy pages them. Who is still a member is read from the
     * database. In one pass that names them, or - as before - each on their
     * own.
     */
    async function tellThemTheyLeft(
      people: Array<User>,
      isInOnePass: boolean,
    ): Promise<void> {
      const teamRow: OnCallDutyPolicyEscalationRuleTeam =
        new OnCallDutyPolicyEscalationRuleTeam();
      teamRow.projectId = projectId;
      teamRow.teamId = platformTeamId;
      teamRow.onCallDutyPolicyId = onCallPolicyId;
      teamRow.onCallDutyPolicyEscalationRuleId = onCallRuleId;

      const ruleRow: OnCallDutyPolicyEscalationRule =
        new OnCallDutyPolicyEscalationRule();
      ruleRow.id = onCallRuleId;
      ruleRow.name = "Level 1";
      ruleRow.order = 1;
      ruleRow.onCallDutyPolicyId = onCallPolicyId;
      ruleRow.onCallDutyPolicy = { name: "Payments" } as never;

      jest
        .spyOn(OnCallDutyPolicyEscalationRuleService, "findBy")
        .mockResolvedValue([ruleRow] as never);
      jest
        .spyOn(EscalationRuleReach, "readPolicyPathsOfPerson")
        .mockResolvedValue(new Map() as never);
      jest
        .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
        .mockResolvedValue(
          URL.fromString("https://oneuptime.example/on-call/payments"),
        );

      // Each on their own: the same code, in no pass.
      const newPass: SpyInstance<typeof SharedReads.newPass> | null =
        isInOnePass
          ? null
          : jest
              .spyOn(SharedReads, "newPass")
              .mockImplementation((): SharedReadsPass => {
                return {
                  run: <T>(inner: () => Promise<T>): Promise<T> => {
                    return inner();
                  },
                } as unknown as SharedReadsPass;
              });

      selects = [];
      isRecording = true;

      try {
        await OnCallLeaveNotices.tellLeft({
          projectId: projectId,
          leavers: people.map((user: User): OnCallLeaver => {
            return { userId: user.id!, teamIds: [platformTeamId] };
          }),
          teamsLeft: {
            teamRows: [teamRow],
            teamNames: new Map<string, string>([
              [platformTeamId.toString().toLowerCase(), "Platform"],
            ]),
          },
        });
        await settle();
      } finally {
        isRecording = false;
        newPass?.mockRestore();
      }
    }

    // A shift reminder, as a tick composes one.
    function shiftReminderFor(
      user: User,
    ): Parameters<
      typeof UserNotificationSettingService.sendUserNotification
    >[0] {
      const what: string =
        "Your on-call shift on Primary for Payments starts in 1 hour";

      return {
        userId: user.id!,
        projectId: projectId,
        eventType: SHIFT_STARTS,
        emailEnvelope: {
          templateType: EmailTemplateType.UserOnCallShiftReminder,
          vars: { onCallPolicyName: "Payments" },
          subject: what,
          isSubjectLiteral: true,
        } as unknown as EmailEnvelope,
        smsMessage: { message: `${what}.` } as SMSMessage,
        callRequestMessage: {
          data: [{ sayMessage: `This is a message from OneUptime. ${what}.` }],
        } as unknown as CallRequestMessage,
        pushNotificationMessage: {
          title: "On-call shift",
          body: what,
        } as PushNotificationMessage,
        whatsAppMessage: {
          templateKey: "oneuptime_on_call_shift_reminder",
          templateVariables: { on_call_policy_name: "Payments" },
        } as unknown as WhatsAppMessagePayload,
        onCallPolicyId: onCallPolicyId,
      };
    }

    /*
     * Each reminded of their shift as a tick reminds them: asked whether
     * they have a setting for it at all, then sent it. In one pass that
     * names everybody, or each on their own. Answers what each was
     * answered. What another server does as each is reminded is
     * `afterReminding`.
     */
    async function remindOfTheirShifts(
      people: Array<User>,
      isInOnePass: boolean,
      afterReminding?: (person: User) => Promise<void>,
    ): Promise<Array<string>> {
      const answers: Array<string> = [];
      const remindEach: () => Promise<void> = async (): Promise<void> => {
        for (const person of people) {
          const hasSetting: boolean =
            await UserNotificationSettingService.hasNotificationSetting({
              userId: person.id!,
              projectId: projectId,
              eventType: SHIFT_STARTS,
            });

          answers.push(`${person.id!.toString()} ${hasSetting}`);

          await UserNotificationSettingService.sendUserNotification(
            shiftReminderFor(person),
          );

          if (afterReminding) {
            await afterReminding(person);
          }
        }
      };

      selects = [];
      isRecording = true;

      try {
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
      } finally {
        isRecording = false;
      }

      return answers;
    }

    test("people one delete takes out of a team are told through tellLeft in one pass: each table one SELECT, for 30 as for 3; each on their own, 30 (#12689)", async () => {
      await tellThemTheyLeft(await addOnCallPeople(30), false);

      expect(selectsFrom("UserNotificationSetting")).toBe(30);
      for (const method of METHOD_TABLES) {
        expect({
          table: method.table,
          selects: selectsFrom(method.table),
        }).toEqual({ table: method.table, selects: 30 });
      }
      const eachOnTheirOwn: Array<string> = sentInOrder();

      await empty();
      sent = [];
      await tellThemTheyLeft(await addOnCallPeople(30), true);

      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      expect(emailsSent()).toHaveLength(30);

      const readsForThirty: Record<string, number> = {};

      for (const table of [
        "UserNotificationSetting",
        "UserWebhook",
        ...METHOD_TABLES.map((method: { table: string }): string => {
          return method.table;
        }),
      ]) {
        readsForThirty[table] = selectsFrom(table);
        expect({ table: table, selects: selectsFrom(table) }).toEqual({
          table: table,
          selects: 1,
        });
      }

      // 3 people leaving read as much as 30.
      await empty();
      await tellThemTheyLeft(await addOnCallPeople(3, 100), true);

      for (const table of Object.keys(readsForThirty)) {
        expect({ table: table, selects: selectsFrom(table) }).toEqual({
          table: table,
          selects: readsForThirty[table],
        });
      }
    }, 120_000);

    test("people one delete takes out of a team are each sent through tellLeft in one pass what they were sent on their own; nobody who is not a member is told (#12689)", async () => {
      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();
        const people: Array<User> = await addOnCallPeople(3);

        // Turned off being told they were removed: no setting for it.
        people.push(await addOnCallPerson(4, "member", [SHIFT_STARTS]));
        // None of these is a member of the project.
        people.push(await addOnCallPerson(5, "invited"));
        people.push(await addOnCallPerson(6, "membershipDeleted"));
        people.push(await addOnCallPerson(7, "otherProject"));

        return people;
      };

      await tellThemTheyLeft(await build(), false);
      const eachOnTheirOwn: Array<string> = sentInOrder();

      sent = [];
      await tellThemTheyLeft(await build(), true);

      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      expect(emailsSent()).toEqual([
        "owner1@example.com",
        "owner2@example.com",
        "owner3@example.com",
      ]);
      expect(selectsFrom("UserNotificationSetting")).toBe(1);
    }, 120_000);

    test("whether each person a tick reminds of their shift has a setting is one SELECT, for 30 as for 3; each on their own, a COUNT each (#12689)", async () => {
      const eachOnTheirOwnAnswers: Array<string> = await remindOfTheirShifts(
        await addOnCallPeople(30),
        false,
      );

      // Each: whether they have a setting, and the setting.
      expect(countsOf("UserNotificationSetting")).toBe(30);
      expect(selectsFrom("UserNotificationSetting")).toBe(60);
      const eachOnTheirOwn: Array<string> = sentInOrder();

      await empty();
      sent = [];
      const inOnePassAnswers: Array<string> = await remindOfTheirShifts(
        await addOnCallPeople(30),
        true,
      );

      // Whether they have one, and the setting: a SELECT each, for all 30.
      expect(countsOf("UserNotificationSetting")).toBe(0);
      expect(selectsFrom("UserNotificationSetting")).toBe(2);
      expect(inOnePassAnswers).toEqual(eachOnTheirOwnAnswers);
      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      expect(emailsSent()).toHaveLength(30);

      await empty();
      await remindOfTheirShifts(await addOnCallPeople(3, 100), true);

      expect(selectsFrom("UserNotificationSetting")).toBe(2);
    }, 120_000);

    test("everybody a tick reminds is answered and sent in one pass what each was on their own: a member or not, with a setting or not (#12689)", async () => {
      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();
        const people: Array<User> = await addOnCallPeople(2);

        // No setting for their shifts: answered no, and sent nothing.
        people.push(await addOnCallPerson(3, "member", [REMOVED]));
        // Not a member, with a setting: any row of theirs counts. Sent nothing.
        people.push(await addOnCallPerson(4, "invited"));
        // A member of another project only, with no setting in this one.
        people.push(await addOnCallPerson(5, "otherProject", []));

        return people;
      };

      const eachOnTheirOwnAnswers: Array<string> = await remindOfTheirShifts(
        await build(),
        false,
      );
      const eachOnTheirOwn: Array<string> = sentInOrder();

      sent = [];
      const inOnePassAnswers: Array<string> = await remindOfTheirShifts(
        await build(),
        true,
      );

      expect(inOnePassAnswers).toEqual(eachOnTheirOwnAnswers);
      expect(
        inOnePassAnswers.map((answer: string): boolean => {
          return answer.endsWith(" true");
        }),
      ).toEqual([true, true, false, true, false]);
      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      expect(emailsSent()).toEqual([
        "owner1@example.com",
        "owner2@example.com",
      ]);
      // Only the two the SELECT for everybody found none for counted their own.
      expect(countsOf("UserNotificationSetting")).toBe(2);
    }, 120_000);

    test("a reminder's person whose setting another server inserts after everybody's were read is found by their own COUNT, and reminded as it says (#12689)", async () => {
      const first: string = "10000000-0000-4000-8000-000000000001";
      const second: string = "10000000-0000-4000-8000-000000000002";

      const build: () => Promise<Array<User>> = async (): Promise<
        Array<User>
      > => {
        await empty();

        // Person 1 has one: their reminder reads everybody's settings.
        return [
          await addOnCallPerson(1),
          await addOnCallPerson(2, "member", [REMOVED]),
        ];
      };

      // Person 2's, email and SMS on: made by another server as person 1 is reminded.
      const madeElsewhere: (person: User) => Promise<void> = async (
        person: User,
      ): Promise<void> => {
        if (person.id!.toString() === first) {
          await insert("UserNotificationSetting", {
            projectId: projectId.toString(),
            userId: second,
            eventType: SHIFT_STARTS,
            alertByEmail: true,
            alertBySMS: true,
          });
        }
      };

      const eachOnTheirOwnAnswers: Array<string> = await remindOfTheirShifts(
        await build(),
        false,
        madeElsewhere,
      );
      const eachOnTheirOwn: Array<string> = sentInOrder();

      sent = [];
      const inOnePassAnswers: Array<string> = await remindOfTheirShifts(
        await build(),
        true,
        madeElsewhere,
      );

      expect(inOnePassAnswers).toEqual(eachOnTheirOwnAnswers);
      expect(inOnePassAnswers).toEqual([`${first} true`, `${second} true`]);
      expect(sentInOrder()).toEqual(eachOnTheirOwn);
      // Person 2 counted their own, and was reminded by email and SMS, as theirs says.
      expect(countsOf("UserNotificationSetting")).toBe(1);
      expect(emailsSent()).toEqual([
        "owner1@example.com",
        "owner2@example.com",
      ]);
      expect(
        sent.filter((one: Sent): boolean => {
          return one.channel === "sms";
        }),
      ).toHaveLength(2);
    }, 120_000);
  },
);
