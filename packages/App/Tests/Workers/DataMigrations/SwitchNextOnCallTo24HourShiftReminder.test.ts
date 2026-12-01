import Project from "Common/Models/DatabaseModels/Project";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import UserNotificationSetting from "Common/Models/DatabaseModels/UserNotificationSetting";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import UserOnCallShiftReminderService from "Common/Server/Services/UserOnCallShiftReminderService";
import logger from "Common/Server/Utils/Logger";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import SwitchNextOnCallTo24HourShiftReminder from "../../../FeatureSet/Workers/DataMigrations/SwitchNextOnCallTo24HourShiftReminder";
import fs from "fs";
import path from "path";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const PROJECT_1: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_2: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const USER_A: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const USER_B: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
const NEXT_SETTING_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const BEFORE_SETTING_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);

const DATA_MIGRATIONS_INDEX: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/DataMigrations/Index.ts",
);

function makeProject(id: ObjectID): Project {
  const p: Project = new Project();
  p._id = id.toString();
  return p;
}

function makeMember(userId: ObjectID | undefined): TeamMember {
  const m: TeamMember = new TeamMember();
  if (userId) {
    m.userId = userId;
  }
  return m;
}

function makeSetting(
  overrides: Partial<UserNotificationSetting> & {
    id?: ObjectID;
    eventType: NotificationSettingEventType;
  },
): UserNotificationSetting {
  const setting: UserNotificationSetting = new UserNotificationSetting();
  setting._id = (overrides.id || ObjectID.generate()).toString();
  setting.eventType = overrides.eventType;
  setting.alertByEmail = overrides.alertByEmail ?? false;
  setting.alertBySMS = overrides.alertBySMS ?? false;
  setting.alertByCall = overrides.alertByCall ?? false;
  setting.alertByPush = overrides.alertByPush ?? false;
  setting.alertByWhatsApp = overrides.alertByWhatsApp ?? false;
  setting.alertByTelegram = overrides.alertByTelegram ?? false;
  setting.alertBySlack = overrides.alertBySlack ?? false;
  setting.alertByMicrosoftTeams = overrides.alertByMicrosoftTeams ?? false;
  setting.alertByMattermost = overrides.alertByMattermost ?? false;
  setting.alertByWebhook = overrides.alertByWebhook ?? false;
  setting.alertByCustomChannel = overrides.alertByCustomChannel ?? false;
  return setting;
}

describe("SwitchNextOnCallTo24HourShiftReminder", () => {
  const migration: SwitchNextOnCallTo24HourShiftReminder =
    new SwitchNextOnCallTo24HourShiftReminder();

  let reminderCountByKey: Map<string, number>;
  let settingsByKey: Map<string, UserNotificationSetting>;
  let addedShiftSettings: Array<{ userId: string; projectId: string }>;
  let addedDefaultReminders: Array<{ userId: string; projectId: string }>;
  let updatedSettingIds: Array<{
    id: string;
    alertByEmail: boolean | undefined;
  }>;
  let errorLogs: Array<string>;

  function memberKey(userId: ObjectID, projectId: ObjectID): string {
    return `${userId.toString()}|${projectId.toString()}`;
  }

  function settingKey(
    userId: ObjectID,
    projectId: ObjectID,
    eventType: NotificationSettingEventType,
  ): string {
    return `${userId.toString()}|${projectId.toString()}|${eventType}`;
  }

  beforeEach(() => {
    reminderCountByKey = new Map();
    settingsByKey = new Map();
    addedShiftSettings = [];
    addedDefaultReminders = [];
    updatedSettingIds = [];
    errorLogs = [];

    jest.spyOn(logger, "error").mockImplementation((msg: unknown): void => {
      errorLogs.push(String(msg));
      return undefined;
    });

    jest
      .spyOn(UserOnCallShiftReminderService, "countBy")
      .mockImplementation((async (args: {
        query: { userId: ObjectID; projectId: ObjectID };
      }) => {
        const count: number =
          reminderCountByKey.get(
            memberKey(args.query.userId, args.query.projectId),
          ) || 0;
        return new PositiveNumber(count);
      }) as never);

    jest
      .spyOn(UserNotificationSettingService, "findOneBy")
      .mockImplementation((async (args: {
        query: {
          userId: ObjectID;
          projectId: ObjectID;
          eventType: NotificationSettingEventType;
        };
      }) => {
        return (
          settingsByKey.get(
            settingKey(
              args.query.userId,
              args.query.projectId,
              args.query.eventType,
            ),
          ) || null
        );
      }) as never);

    jest
      .spyOn(
        UserNotificationSettingService,
        "addShiftReminderNotificationSettings",
      )
      .mockImplementation((async (userId: ObjectID, projectId: ObjectID) => {
        addedShiftSettings.push({
          userId: userId.toString(),
          projectId: projectId.toString(),
        });
      }) as never);

    jest
      .spyOn(UserOnCallShiftReminderService, "addDefaultReminderForUser")
      .mockImplementation((async (userId: ObjectID, projectId: ObjectID) => {
        const key: string = memberKey(userId, projectId);
        const existing: number = reminderCountByKey.get(key) || 0;
        if (existing > 0) {
          return false;
        }
        reminderCountByKey.set(key, 1);
        addedDefaultReminders.push({
          userId: userId.toString(),
          projectId: projectId.toString(),
        });
        return true;
      }) as never);

    jest
      .spyOn(UserNotificationSettingService, "updateOneById")
      .mockImplementation((async (args: {
        id: ObjectID;
        data: { alertByEmail?: boolean };
      }) => {
        updatedSettingIds.push({
          id: args.id.toString(),
          alertByEmail: args.data.alertByEmail,
        });
        for (const setting of settingsByKey.values()) {
          if (
            setting.id?.toString() === args.id.toString() &&
            args.data.alertByEmail !== undefined
          ) {
            setting.alertByEmail = args.data.alertByEmail;
          }
        }
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is registered once in DataMigrations/Index.ts after AddShiftReminderNotificationSettingsForUsers and before the two final slots", () => {
    const source: string = fs.readFileSync(DATA_MIGRATIONS_INDEX, "utf8");
    const registrations: Array<string> = Array.from(
      source.matchAll(/new\s+([A-Za-z0-9_]+)\(\)/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    const matches: Array<string> = registrations.filter(
      (name: string): boolean => {
        return name === "SwitchNextOnCallTo24HourShiftReminder";
      },
    );

    expect(matches).toHaveLength(1);
    expect(
      registrations.indexOf("SwitchNextOnCallTo24HourShiftReminder"),
    ).toBeGreaterThan(
      registrations.indexOf("AddShiftReminderNotificationSettingsForUsers"),
    );
    expect(
      registrations.indexOf("SwitchNextOnCallTo24HourShiftReminder"),
    ).toBeLessThan(
      registrations.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
    );
    expect(registrations[registrations.length - 2]).toBe(
      "BackfillIncidentCallTranscriptSignInAccount",
    );
    expect(registrations[registrations.length - 1]).toBe(
      "AddAuditLogMcpClientColumns",
    );
  });

  test("migrates a member on the untouched email-only next-on-call default with no shift reminders", async () => {
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    );
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
      ),
      makeSetting({
        id: BEFORE_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        alertByEmail: true,
        alertByPush: true,
      }),
    );

    const migrated: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );

    expect(migrated).toBe(true);
    expect(addedShiftSettings).toEqual([]);
    expect(addedDefaultReminders).toEqual([
      { userId: USER_A.toString(), projectId: PROJECT_1.toString() },
    ]);
    expect(updatedSettingIds).toEqual([
      { id: NEXT_SETTING_ID.toString(), alertByEmail: false },
    ]);

    // Running a second time is a no-op.
    const secondRun: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );
    expect(secondRun).toBe(false);
    expect(addedDefaultReminders).toHaveLength(1);
    expect(updatedSettingIds).toHaveLength(1);
  });

  test("seeds missing shift-reminder notification settings before adding the 24h reminder", async () => {
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    );

    const migrated: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );

    expect(migrated).toBe(true);
    expect(addedShiftSettings).toEqual([
      { userId: USER_A.toString(), projectId: PROJECT_1.toString() },
    ]);
    expect(addedDefaultReminders).toHaveLength(1);
    expect(updatedSettingIds).toEqual([
      { id: NEXT_SETTING_ID.toString(), alertByEmail: false },
    ]);
  });

  test("skips a member who already configured a shift reminder", async () => {
    reminderCountByKey.set(memberKey(USER_A, PROJECT_1), 1);
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    );

    const migrated: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );

    expect(migrated).toBe(false);
    expect(addedDefaultReminders).toEqual([]);
    expect(updatedSettingIds).toEqual([]);
  });

  test("skips a member who already turned off 'You are up next on-call'", async () => {
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: false,
      }),
    );

    const migrated: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );

    expect(migrated).toBe(false);
    expect(addedDefaultReminders).toEqual([]);
    expect(updatedSettingIds).toEqual([]);
  });

  test.each([
    "alertBySMS",
    "alertByCall",
    "alertByPush",
    "alertByWhatsApp",
    "alertByTelegram",
    "alertBySlack",
    "alertByMicrosoftTeams",
    "alertByMattermost",
    "alertByWebhook",
    "alertByCustomChannel",
  ] as Array<keyof UserNotificationSetting>)(
    "skips a member who enabled %s on 'You are up next on-call'",
    async (channel: keyof UserNotificationSetting) => {
      settingsByKey.set(
        settingKey(
          USER_A,
          PROJECT_1,
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        ),
        makeSetting({
          id: NEXT_SETTING_ID,
          eventType:
            NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
          alertByEmail: true,
          [channel]: true,
        }),
      );

      const migrated: boolean =
        await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
          USER_A,
          PROJECT_1,
        );

      expect(migrated).toBe(false);
      expect(addedDefaultReminders).toEqual([]);
      expect(updatedSettingIds).toEqual([]);
    },
  );

  test("skips a member who explicitly muted 'Before my on-call shift starts'", async () => {
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    );
    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_1,
        NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
      ),
      makeSetting({
        id: BEFORE_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        alertByEmail: false,
        alertByPush: false,
      }),
    );

    const migrated: boolean =
      await SwitchNextOnCallTo24HourShiftReminder.migrateMember(
        USER_A,
        PROJECT_1,
      );

    expect(migrated).toBe(false);
    expect(addedDefaultReminders).toEqual([]);
    expect(updatedSettingIds).toEqual([]);
  });

  test("walks every project and deduplicates members across teams, isolating errors", async () => {
    jest
      .spyOn(ProjectService, "findAllBy")
      .mockResolvedValue([makeProject(PROJECT_1), makeProject(PROJECT_2)]);

    jest.spyOn(TeamMemberService, "findBy").mockImplementation((async (args: {
      query: { projectId: ObjectID };
    }) => {
      if (args.query.projectId.toString() === PROJECT_1.toString()) {
        throw new Error("temporary DB failure");
      }

      return [makeMember(USER_A), makeMember(USER_A), makeMember(USER_B)];
    }) as never);

    settingsByKey.set(
      settingKey(
        USER_A,
        PROJECT_2,
        NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
      ),
      makeSetting({
        id: NEXT_SETTING_ID,
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    );

    const migrateSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SwitchNextOnCallTo24HourShiftReminder,
      "migrateMember",
    );

    await migration.migrate();

    // PROJECT_1 logged an error, but PROJECT_2 still ran and deduplicated USER_A.
    expect(errorLogs.length).toBeGreaterThanOrEqual(1);
    expect(migrateSpy).toHaveBeenCalledTimes(2);
    expect(addedDefaultReminders).toEqual([
      { userId: USER_A.toString(), projectId: PROJECT_2.toString() },
    ]);

    await expect(migration.rollback()).resolves.toBeUndefined();
  });
});
