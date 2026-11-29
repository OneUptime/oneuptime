import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * PasswordHash carries a pre-existing TS5.9 diagnostic that fails any suite
 * whose runtime require graph reaches it, and DatabaseService imports it.
 */
jest.mock("../../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import DatabaseConfig from "../../../../Server/DatabaseConfig";
import ProjectService from "../../../../Server/Services/ProjectService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import UserNotificationSettingService from "../../../../Server/Services/UserNotificationSettingService";
import UserService from "../../../../Server/Services/UserService";
import XcpNgConnectionService from "../../../../Server/Services/XcpNgConnectionService";
import XcpNgPoolFeedService from "../../../../Server/Services/XcpNgPoolFeedService";
import XcpNgPoolOwnerTeamService from "../../../../Server/Services/XcpNgPoolOwnerTeamService";
import XcpNgPoolOwnerUserService from "../../../../Server/Services/XcpNgPoolOwnerUserService";
import XcpNgPoolService from "../../../../Server/Services/XcpNgPoolService";
import XcpNgApiTokenExpiry, {
  XcpNgApiTokenExpiryRun,
  getApiTokenNoticeOccurrence,
  getApiTokenStepToTell,
  getDueApiTokenStep,
  getToldApiTokenStep,
  isSameApiTokenExpiry,
  readApiTokenNoticeOccurrence,
} from "../../../../Server/Utils/XcpNg/XcpNgApiTokenExpiry";
import { XcpNgApiTokenExpiryStep } from "../../../../Server/Utils/XcpNg/XcpNgApiTokenExpiryNotice";
import Project from "../../../../Models/DatabaseModels/Project";
import User from "../../../../Models/DatabaseModels/User";
import XcpNgConnection from "../../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "../../../../Models/DatabaseModels/XcpNgPool";
import XcpNgPoolOwnerTeam from "../../../../Models/DatabaseModels/XcpNgPoolOwnerTeam";
import XcpNgPoolOwnerUser from "../../../../Models/DatabaseModels/XcpNgPoolOwnerUser";
import URL from "../../../../Types/API/URL";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { Red500, Yellow500 } from "../../../../Types/BrandColors";
import Color from "../../../../Types/Color";
import OneUptimeDate from "../../../../Types/Date";
import EmailTemplateType from "../../../../Types/Email/EmailTemplateType";
import { JSONObject } from "../../../../Types/JSON";
import { OwnerNotificationKind } from "../../../../Types/Notification/OwnerNotificationDelivery";
import NotificationSettingEventType from "../../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../../Types/ObjectID";
import Timezone from "../../../../Types/Timezone";
import { ClockFormat } from "../../../../Types/UserClock";
import XcpNgCollectionMethod from "../../../../Types/XcpNg/XcpNgCollectionMethod";
import {
  InMemoryOwnerNotificationDeliveries,
  useInMemoryOwnerNotificationDeliveries,
  usersNamedBy,
} from "../../../Helpers/InMemoryOwnerNotificationDeliveries";
import timers from "timers";

/*
 * TELLING A CONNECTION'S PEOPLE BEFORE ITS XEN ORCHESTRA API TOKEN EXPIRES
 * (#11316), the hourly job run hour after hour on the real rules
 * (XcpNgApiTokenExpiry), the real words (XcpNgApiTokenExpiryNotice), the
 * real once-only delivery (OwnerNotificationDeliveries) and the real owners'
 * read - the pools' owner users and their owner teams' members, or the
 * project's owners in their place - with the connections, pools, owner
 * tables, teams, project owners and the delivery table stood in for, and
 * what each person is sent recorded.
 *
 * Held: each step - two weeks before, the last day - told once, never on
 * every hourly check; to the right people, each once, with the expiry in
 * their own zone and on their own clock; on the pools' feeds; stopped at
 * once by a new token, and by one renewed in Xen Orchestra; and once
 * however the worker stops.
 */

const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;

// The token expires at 16:00 UTC: 17:00 in Berlin, 11:00 AM in New York.
const EXPIRES_AT: Date = new Date("2026-12-12T16:00:00.000Z");
const EVENT: NotificationSettingEventType =
  NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION;
const DASHBOARD: string = "https://oneuptime.example.com/dashboard";

interface ConnectionRow {
  id: ObjectID;
  projectId: ObjectID;
  projectName: string;
  name: string;
  isApiTokenSet: boolean;
  apiTokenExpiresAt: Date | null;
  apiTokenExpiryWarnedAt: Date | null;
}

interface PoolRow {
  id: ObjectID;
  projectId: ObjectID;
  name: string;
  xcpNgConnectionId: ObjectID | null;
  collectionMethod: XcpNgCollectionMethod;
}

interface Sent {
  userId: string;
  projectId: string;
  eventType: NotificationSettingEventType;
  subject: string;
  templateType: EmailTemplateType | undefined;
  vars: JSONObject;
  sms: string;
  call: string;
  pushTitle: string;
  pushBody: string;
  hasWhatsApp: boolean;
}

interface FeedLine {
  poolId: string;
  color: string;
  text: string;
  more: string;
}

interface World {
  connections: Array<ConnectionRow>;
  pools: Array<PoolRow>;
  poolOwnerUsers: Array<{ poolId: ObjectID; user: User }>;
  poolOwnerTeams: Array<{ poolId: ObjectID; teamId: ObjectID }>;
  teamMembers: Map<string, Array<User>>;
  projectOwners: Map<string, Array<User>>;
  users: Array<User>;
  sent: Array<Sent>;
  seeded: Array<string>;
  feed: Array<FeedLine>;
  // Runs before a take is answered: what changes between a read and a take.
  beforeTake: (() => void) | null;
}

let world: World;
let deliveries: InMemoryOwnerNotificationDeliveries;
let clock: Date;
let userCount: number = 0;

function newWorld(): World {
  return {
    connections: [],
    pools: [],
    poolOwnerUsers: [],
    poolOwnerTeams: [],
    teamMembers: new Map(),
    projectOwners: new Map(),
    users: [],
    sent: [],
    seeded: [],
    feed: [],
    beforeTake: null,
  };
}

function person(
  name: string,
  options: { timezone?: Timezone; clockFormat?: ClockFormat } = {},
): User {
  userCount++;
  const user: User = new User(
    new ObjectID(
      `11316000-0000-4000-8000-${String(userCount).padStart(12, "0")}`,
    ),
  );
  user.name = name as never;
  user.email = `${name.toLowerCase()}@example.com` as never;
  if (options.timezone) {
    user.timezone = options.timezone;
  }
  if (options.clockFormat) {
    user.clockFormat = options.clockFormat;
  }
  world.users.push(user);
  return user;
}

function addConnection(overrides: Partial<ConnectionRow> = {}): ConnectionRow {
  const row: ConnectionRow = {
    id: ObjectID.generate(),
    projectId: ObjectID.generate(),
    projectName: "Infrastructure",
    name: "Paris XO",
    isApiTokenSet: true,
    apiTokenExpiresAt: EXPIRES_AT,
    apiTokenExpiryWarnedAt: null,
    ...overrides,
  };
  world.connections.push(row);
  return row;
}

function addPool(connection: ConnectionRow, name: string): PoolRow {
  const pool: PoolRow = {
    id: ObjectID.generate(),
    projectId: connection.projectId,
    name: name,
    xcpNgConnectionId: connection.id,
    collectionMethod: XcpNgCollectionMethod.Probe,
  };
  world.pools.push(pool);
  return pool;
}

function ownsPool(pool: PoolRow, users: Array<User>): void {
  for (const user of users) {
    world.poolOwnerUsers.push({ poolId: pool.id, user: user });
  }
}

function teamOwnsPool(pool: PoolRow, members: Array<User>): void {
  const teamId: ObjectID = ObjectID.generate();
  world.teamMembers.set(teamId.toString(), members);
  world.poolOwnerTeams.push({ poolId: pool.id, teamId: teamId });
}

function toConnection(row: ConnectionRow): XcpNgConnection {
  const connection: XcpNgConnection = new XcpNgConnection(row.id);
  connection.projectId = row.projectId;
  connection.name = row.name;
  connection.isApiTokenSet = row.isApiTokenSet;
  connection.apiTokenExpiresAt = row.apiTokenExpiresAt
    ? new Date(row.apiTokenExpiresAt.getTime())
    : (undefined as never);
  connection.apiTokenExpiryWarnedAt = row.apiTokenExpiryWarnedAt
    ? new Date(row.apiTokenExpiryWarnedAt.getTime())
    : (undefined as never);
  const project: Project = new Project(row.projectId);
  project.name = row.projectName;
  connection.project = project;
  return connection;
}

function idsIn(value: unknown): Array<string> {
  return value instanceof Includes
    ? (value.values as Array<ObjectID>).map((id: ObjectID): string => {
        return id.toString();
      })
    : [String(value)];
}

function sameMoment(left: unknown, right: unknown): boolean {
  if (left === null || left === undefined) {
    return right === null || right === undefined;
  }

  return (
    right !== null &&
    right !== undefined &&
    new Date(left as Date).getTime() === new Date(right as Date).getTime()
  );
}

function standWorld(): void {
  jest
    .spyOn(XcpNgConnectionService, "findApiTokensExpiringSoon")
    .mockImplementation((async (options?: {
      now?: Date;
    }): Promise<Array<XcpNgConnection>> => {
      const now: number = (options?.now || clock).getTime();

      return world.connections
        .filter((row: ConnectionRow): boolean => {
          return (
            row.isApiTokenSet &&
            row.apiTokenExpiresAt !== null &&
            row.apiTokenExpiresAt.getTime() > now &&
            row.apiTokenExpiresAt.getTime() <= now + 14 * DAY
          );
        })
        .map(toConnection);
    }) as never);

  jest
    .spyOn(XcpNgConnectionService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: JSONObject;
      expectedData: JSONObject;
    }): Promise<boolean> => {
      world.beforeTake?.();

      const row: ConnectionRow | undefined = world.connections.find(
        (candidate: ConnectionRow): boolean => {
          return candidate.id.toString() === input.id.toString();
        },
      );

      if (
        !row ||
        row.isApiTokenSet !== input.expectedData["isApiTokenSet"] ||
        !sameMoment(
          row.apiTokenExpiresAt,
          input.expectedData["apiTokenExpiresAt"],
        ) ||
        !sameMoment(
          row.apiTokenExpiryWarnedAt,
          input.expectedData["apiTokenExpiryWarnedAt"],
        )
      ) {
        return false;
      }

      row.apiTokenExpiryWarnedAt = new Date(
        (input.data["apiTokenExpiryWarnedAt"] as unknown as Date).getTime(),
      );
      return true;
    }) as never);

  jest
    .spyOn(XcpNgConnectionService, "findOneById")
    .mockImplementation((async (input: {
      id: ObjectID;
    }): Promise<XcpNgConnection | null> => {
      const row: ConnectionRow | undefined = world.connections.find(
        (candidate: ConnectionRow): boolean => {
          return candidate.id.toString() === input.id.toString();
        },
      );
      return row ? toConnection(row) : null;
    }) as never);

  jest.spyOn(XcpNgPoolService, "findBy").mockImplementation((async (input: {
    query: JSONObject;
    sort?: JSONObject;
  }): Promise<Array<XcpNgPool>> => {
    return (
      world.pools
        .filter((pool: PoolRow): boolean => {
          return (
            pool.projectId.toString() === String(input.query["projectId"]) &&
            pool.xcpNgConnectionId?.toString() ===
              String(input.query["xcpNgConnectionId"]) &&
            pool.collectionMethod === input.query["collectionMethod"]
          );
        })
        // As Postgres answers the job's sort: by name.
        .sort((left: PoolRow, right: PoolRow): number => {
          return input.sort?.["name"] ? left.name.localeCompare(right.name) : 0;
        })
        .map((pool: PoolRow): XcpNgPool => {
          const model: XcpNgPool = new XcpNgPool(pool.id);
          model.name = pool.name;
          return model;
        })
    );
  }) as never);

  jest
    .spyOn(XcpNgPoolOwnerUserService, "findBy")
    .mockImplementation((async (input: {
      query: JSONObject;
    }): Promise<Array<XcpNgPoolOwnerUser>> => {
      const poolIds: Array<string> = idsIn(input.query["xcpNgPoolId"]);

      return world.poolOwnerUsers
        .filter((owner: { poolId: ObjectID }): boolean => {
          return poolIds.includes(owner.poolId.toString());
        })
        .map((owner: { user: User }): XcpNgPoolOwnerUser => {
          const row: XcpNgPoolOwnerUser = new XcpNgPoolOwnerUser();
          row.user = owner.user;
          return row;
        });
    }) as never);

  jest
    .spyOn(XcpNgPoolOwnerTeamService, "findBy")
    .mockImplementation((async (input: {
      query: JSONObject;
    }): Promise<Array<XcpNgPoolOwnerTeam>> => {
      const poolIds: Array<string> = idsIn(input.query["xcpNgPoolId"]);

      return world.poolOwnerTeams
        .filter((owner: { poolId: ObjectID }): boolean => {
          return poolIds.includes(owner.poolId.toString());
        })
        .map((owner: { teamId: ObjectID }): XcpNgPoolOwnerTeam => {
          const row: XcpNgPoolOwnerTeam = new XcpNgPoolOwnerTeam();
          row.teamId = owner.teamId;
          return row;
        });
    }) as never);

  jest.spyOn(TeamMemberService, "getUsersInTeams").mockImplementation((async (
    teamIds: Array<ObjectID>,
  ): Promise<Array<User>> => {
    return teamIds.flatMap((teamId: ObjectID): Array<User> => {
      return world.teamMembers.get(teamId.toString()) || [];
    });
  }) as never);

  jest.spyOn(ProjectService, "getOwners").mockImplementation((async (
    projectId: ObjectID,
  ): Promise<Array<User>> => {
    return world.projectOwners.get(projectId.toString()) || [];
  }) as never);

  jest.spyOn(UserService, "findBy").mockImplementation((async (input: {
    query: JSONObject;
  }): Promise<Array<User>> => {
    return usersNamedBy(world.users, input.query);
  }) as never);

  jest
    .spyOn(UserNotificationSettingService, "ensureSettingExistsForUser")
    .mockImplementation((async (input: {
      userId: ObjectID;
      eventType: NotificationSettingEventType;
    }): Promise<void> => {
      world.seeded.push(`${input.userId.toString()}|${input.eventType}`);
    }) as never);

  jest
    .spyOn(UserNotificationSettingService, "sendUserNotification")
    .mockImplementation((async (input: {
      userId: ObjectID;
      projectId: ObjectID;
      eventType: NotificationSettingEventType;
      emailEnvelope: {
        subject: string;
        templateType?: EmailTemplateType;
        vars: JSONObject;
      };
      smsMessage: { message: string };
      callRequestMessage: { data: Array<{ sayMessage: string }> };
      pushNotificationMessage: { title: string; body: string };
      whatsAppMessage?: unknown;
    }): Promise<void> => {
      world.sent.push({
        userId: input.userId.toString(),
        projectId: input.projectId.toString(),
        eventType: input.eventType,
        subject: input.emailEnvelope.subject,
        templateType: input.emailEnvelope.templateType,
        vars: input.emailEnvelope.vars,
        sms: input.smsMessage.message,
        call: input.callRequestMessage.data[0]!.sayMessage,
        pushTitle: input.pushNotificationMessage.title,
        pushBody: input.pushNotificationMessage.body,
        hasWhatsApp: input.whatsAppMessage !== undefined,
      });
    }) as never);

  jest
    .spyOn(XcpNgPoolFeedService, "createXcpNgPoolFeedItem")
    .mockImplementation((async (input: {
      xcpNgPoolId: ObjectID;
      displayColor?: Color;
      feedInfoInMarkdown: string;
      moreInformationInMarkdown?: string;
    }): Promise<void> => {
      world.feed.push({
        poolId: input.xcpNgPoolId.toString(),
        color: input.displayColor?.toString() || "",
        text: input.feedInfoInMarkdown,
        more: input.moreInformationInMarkdown || "",
      });
    }) as never);

  jest
    .spyOn(DatabaseConfig, "getDashboardUrl")
    .mockResolvedValue(URL.fromString(DASHBOARD));
}

// One hourly run, at `at`.
async function runAt(at: Date): Promise<XcpNgApiTokenExpiryRun> {
  clock = at;
  return await XcpNgApiTokenExpiry.warnExpiringTokens({ now: at });
}

// Lets a run that will never finish - a stopped worker's - get as far as it ever will.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await new Promise<void>((resolve: () => void) => {
      timers.setImmediate(resolve);
    });
  }
}

function sentTo(user: User): Array<Sent> {
  return world.sent.filter((sent: Sent): boolean => {
    return sent.userId === user.id!.toString();
  });
}

beforeEach(() => {
  world = newWorld();
  userCount = 0;
  clock = new Date(EXPIRES_AT.getTime() - 20 * DAY);
  deliveries = useInMemoryOwnerNotificationDeliveries();
  standWorld();
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(clock.getTime());
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("which step is due, and whether it was told", () => {
  test("two weeks before, then the last day, then nothing once it expired", () => {
    const at: (beforeMs: number) => XcpNgApiTokenExpiryStep | null = (
      beforeMs: number,
    ): XcpNgApiTokenExpiryStep | null => {
      return getDueApiTokenStep({
        expiresAt: EXPIRES_AT,
        now: new Date(EXPIRES_AT.getTime() - beforeMs),
      });
    };

    expect(at(15 * DAY)).toBeNull();
    expect(at(14 * DAY)).toBe(XcpNgApiTokenExpiryStep.TwoWeeks);
    expect(at(2 * DAY)).toBe(XcpNgApiTokenExpiryStep.TwoWeeks);
    expect(at(DAY + 1)).toBe(XcpNgApiTokenExpiryStep.TwoWeeks);
    expect(at(DAY)).toBe(XcpNgApiTokenExpiryStep.LastDay);
    expect(at(1)).toBe(XcpNgApiTokenExpiryStep.LastDay);
    expect(at(0)).toBeNull();
    expect(at(-HOUR)).toBeNull();
  });

  test("what was told is read from when it was: before the last day, the two weeks' step; on it, the last", () => {
    expect(
      getToldApiTokenStep({ expiresAt: EXPIRES_AT, warnedAt: null }),
    ).toBeNull();
    expect(
      getToldApiTokenStep({
        expiresAt: EXPIRES_AT,
        warnedAt: new Date(EXPIRES_AT.getTime() - 10 * DAY),
      }),
    ).toBe(XcpNgApiTokenExpiryStep.TwoWeeks);
    expect(
      getToldApiTokenStep({
        expiresAt: EXPIRES_AT,
        warnedAt: new Date(EXPIRES_AT.getTime() - 20 * HOUR),
      }),
    ).toBe(XcpNgApiTokenExpiryStep.LastDay);
  });

  test("a step is told only when it comes after the last one told, and a token first read on its last day is told once", () => {
    const now: Date = new Date(EXPIRES_AT.getTime() - 10 * HOUR);

    expect(
      getApiTokenStepToTell({ expiresAt: EXPIRES_AT, warnedAt: null, now }),
    ).toBe(XcpNgApiTokenExpiryStep.LastDay);
    expect(
      getApiTokenStepToTell({
        expiresAt: EXPIRES_AT,
        warnedAt: new Date(EXPIRES_AT.getTime() - 13 * DAY),
        now,
      }),
    ).toBe(XcpNgApiTokenExpiryStep.LastDay);
    expect(
      getApiTokenStepToTell({
        expiresAt: EXPIRES_AT,
        warnedAt: new Date(EXPIRES_AT.getTime() - 11 * HOUR),
        now,
      }),
    ).toBeNull();
  });

  test("a notice's occurrence is the token's expiry minute and its step, read back as both", () => {
    for (const step of [
      XcpNgApiTokenExpiryStep.TwoWeeks,
      XcpNgApiTokenExpiryStep.LastDay,
    ]) {
      const occurrence: number = getApiTokenNoticeOccurrence({
        expiresAt: EXPIRES_AT,
        step,
      });

      // An integer column holds it.
      expect(occurrence).toBeLessThan(2 ** 31);
      expect(readApiTokenNoticeOccurrence(occurrence)).toEqual({
        expiresAtMinute: Math.floor(EXPIRES_AT.getTime() / 60000),
        step,
      });
      expect(isSameApiTokenExpiry(EXPIRES_AT, occurrence)).toBe(true);
      expect(
        isSameApiTokenExpiry(new Date(EXPIRES_AT.getTime() + DAY), occurrence),
      ).toBe(false);
      expect(isSameApiTokenExpiry(null, occurrence)).toBe(false);
    }
  });
});

describe("the hourly job", () => {
  test("two weeks before: each owner of the pools it reads is told once, the team's members too, with the expiry in their own zone and on their own clock", async () => {
    const connection: ConnectionRow = addConnection();
    const production: PoolRow = addPool(connection, "Production");
    const lab: PoolRow = addPool(connection, "Lab");
    const ana: User = person("Ana", {
      timezone: Timezone.EuropeBerlin,
      clockFormat: ClockFormat.TwentyFourHour,
    });
    const ben: User = person("Ben", {
      timezone: Timezone.AmericaNew_York,
      clockFormat: ClockFormat.TwelveHour,
    });
    const cy: User = person("Cy");
    ownsPool(production, [ana, ben]);
    // Ana owns Lab too, and is on its team: told once all the same.
    ownsPool(lab, [ana]);
    teamOwnsPool(lab, [ana, cy]);

    const run: XcpNgApiTokenExpiryRun = await runAt(
      new Date(EXPIRES_AT.getTime() - 13 * DAY - 2 * HOUR),
    );

    expect(run).toEqual({ read: 1, told: 1 });
    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ben)).toHaveLength(1);
    expect(sentTo(cy)).toHaveLength(1);

    const toAna: Sent = sentTo(ana)[0]!;

    expect(toAna).toMatchObject({
      projectId: connection.projectId.toString(),
      eventType: EVENT,
      templateType: EmailTemplateType.XcpNgApiTokenExpiring,
      subject:
        "[XCP-ng] The Xen Orchestra API token of Paris XO expires in 14 days",
      hasWhatsApp: false,
    });
    // Ana's 24-hour clock, in Berlin; Ben's 12-hour, in New York.
    expect(toAna.sms).toContain("17:00");
    expect(toAna.sms).toContain("CET");
    expect(toAna.sms).not.toMatch(/\bPM\b/);
    expect(sentTo(ben)[0]!.sms).toContain("11:00 AM");
    expect(sentTo(ben)[0]!.sms).toContain("EST");
    expect(String(toAna.vars["expiresAt"])).toContain("17:00");
    expect(String(sentTo(ben)[0]!.vars["expiresAt"])).toContain("11:00 AM");
    // Cy set no zone: the email names the zones every owner email does, the SMS UTC.
    expect(String(sentTo(cy)[0]!.vars["expiresAt"])).toContain("UTC");
    expect(String(sentTo(cy)[0]!.vars["expiresAt"])).toContain("<br/>");
    expect(sentTo(cy)[0]!.sms).toContain("4:00 PM UTC");

    // What to do, and where: Edit Connection, opened by the link.
    const editLink: string = `${DASHBOARD}/${connection.projectId.toString()}/xcp-ng/connections/${connection.id.toString()}?edit=connection`;
    expect(toAna.vars["editConnectionLink"]).toBe(editLink);
    expect(toAna.sms).toContain(editLink);
    expect(toAna.vars["poolNames"]).toEqual(["Lab", "Production"]);
    expect(toAna.vars["isOwner"]).toBe("true");
    expect(toAna.vars["isLastDay"]).toBeUndefined();

    // Each seeded first, for a member who joined before the setting existed.
    expect(world.seeded.sort()).toEqual(
      [ana, ben, cy]
        .map((user: User): string => {
          return `${user.id!.toString()}|${EVENT}`;
        })
        .sort(),
    );

    // The pools' feeds say so, once each.
    expect(
      world.feed.map((line: FeedLine): string => {
        return line.poolId;
      }),
    ).toEqual([lab.id.toString(), production.id.toString()]);
    expect(world.feed[0]!.color).toBe(Yellow500.toString());
    expect(world.feed[0]!.text).toContain("expires on 2026-12-12, in 14 days");
  });

  test("never on every hourly check: the next runs of the day tell nobody", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    ownsPool(pool, [ana]);

    const first: Date = new Date(EXPIRES_AT.getTime() - 14 * DAY + HOUR);

    await runAt(first);

    for (let hour: number = 1; hour <= 30; hour++) {
      const run: XcpNgApiTokenExpiryRun = await runAt(
        new Date(first.getTime() + hour * HOUR),
      );
      expect(run.told).toBe(0);
    }

    expect(sentTo(ana)).toHaveLength(1);
    expect(world.feed).toHaveLength(1);
  });

  test("on its last day: told again, once, as its last day, and the feed says so in red", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana", {
      clockFormat: ClockFormat.TwentyFourHour,
    });
    ownsPool(pool, [ana]);

    await runAt(new Date(EXPIRES_AT.getTime() - 14 * DAY + HOUR));
    await runAt(new Date(EXPIRES_AT.getTime() - 20 * HOUR));
    await runAt(new Date(EXPIRES_AT.getTime() - 19 * HOUR));
    await runAt(new Date(EXPIRES_AT.getTime() - HOUR));

    expect(sentTo(ana)).toHaveLength(2);

    const lastDay: Sent = sentTo(ana)[1]!;

    expect(lastDay.subject).toBe(
      "[XCP-ng] The Xen Orchestra API token of Paris XO expires within a day",
    );
    expect(lastDay.vars["isLastDay"]).toBe("true");
    expect(lastDay.sms).toContain(
      "expires within a day, on Dec 12, 2026, 16:00 UTC.",
    );
    expect(world.feed).toHaveLength(2);
    expect(world.feed[1]!.color).toBe(Red500.toString());
    expect(world.feed[1]!.text).toContain(
      "expires within a day, on 2026-12-12",
    );
  });

  test("a token whose expiry is first read on its last day is told once, as its last day", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    ownsPool(pool, [ana]);

    await runAt(new Date(EXPIRES_AT.getTime() - 10 * HOUR));
    await runAt(new Date(EXPIRES_AT.getTime() - 9 * HOUR));

    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ana)[0]!.vars["isLastDay"]).toBe("true");
  });

  test("a token that has expired, or is further off than two weeks, is told of by nobody", async () => {
    const connection: ConnectionRow = addConnection();
    ownsPool(addPool(connection, "Production"), [person("Ana")]);

    await runAt(new Date(EXPIRES_AT.getTime() - 15 * DAY));
    await runAt(new Date(EXPIRES_AT.getTime() + HOUR));

    expect(world.sent).toEqual([]);
    expect(world.feed).toEqual([]);
  });

  test("a new token stops it at once: the old one's last day is never told, the new one's two weeks are", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    ownsPool(pool, [ana]);

    await runAt(new Date(EXPIRES_AT.getTime() - 13 * DAY));
    expect(sentTo(ana)).toHaveLength(1);

    // A new token is saved: its expiry and what was told are forgotten.
    connection.apiTokenExpiresAt = null;
    connection.apiTokenExpiryWarnedAt = null;

    await runAt(new Date(EXPIRES_AT.getTime() - 20 * HOUR));
    expect(sentTo(ana)).toHaveLength(1);

    // The probe reads the new token's expiry: 30 days on.
    const renewedExpiry: Date = new Date(EXPIRES_AT.getTime() + 29 * DAY);
    connection.apiTokenExpiresAt = renewedExpiry;

    await runAt(new Date(EXPIRES_AT.getTime() - 19 * HOUR));
    expect(sentTo(ana)).toHaveLength(1);

    await runAt(new Date(renewedExpiry.getTime() - 14 * DAY + HOUR));
    expect(sentTo(ana)).toHaveLength(2);
    expect(sentTo(ana)[1]!.subject).toContain("expires in 14 days");
  });

  test("a token replaced between the run's read and its take is told of by nobody", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    ownsPool(pool, [ana]);

    world.beforeTake = (): void => {
      connection.apiTokenExpiresAt = null;
      connection.apiTokenExpiryWarnedAt = null;
    };

    const run: XcpNgApiTokenExpiryRun = await runAt(
      new Date(EXPIRES_AT.getTime() - 13 * DAY),
    );

    expect(run.told).toBe(0);
    expect(world.sent).toEqual([]);
    expect(world.feed).toEqual([]);

    // And what was written of whom to tell is given up on the next run.
    world.beforeTake = null;
    await runAt(new Date(EXPIRES_AT.getTime() - 13 * DAY + 10 * 60 * 1000));

    expect(world.sent).toEqual([]);
  });

  test("pools nobody owns: the project's owners are told in their place, and the email says why", async () => {
    const connection: ConnectionRow = addConnection();
    addPool(connection, "Production");
    const owner: User = person("Olga");
    world.projectOwners.set(connection.projectId.toString(), [owner]);

    await runAt(new Date(EXPIRES_AT.getTime() - 13 * DAY));

    expect(sentTo(owner)).toHaveLength(1);
    expect(sentTo(owner)[0]!.vars["isOwner"]).toBeUndefined();
  });

  test("only the pools the connection reads: a pool switched back to the agent, or another connection's, is no reason to tell its owners", async () => {
    const connection: ConnectionRow = addConnection();
    const other: ConnectionRow = addConnection({
      projectId: connection.projectId,
      name: "Lyon XO",
      apiTokenExpiresAt: new Date(EXPIRES_AT.getTime() + 300 * DAY),
    });
    const read: PoolRow = addPool(connection, "Production");
    const agentPool: PoolRow = addPool(connection, "Old");
    agentPool.collectionMethod = XcpNgCollectionMethod.Agent;
    const othersPool: PoolRow = addPool(other, "Lyon");
    const ana: User = person("Ana");
    const ben: User = person("Ben");
    const cy: User = person("Cy");
    ownsPool(read, [ana]);
    ownsPool(agentPool, [ben]);
    ownsPool(othersPool, [cy]);

    await runAt(new Date(EXPIRES_AT.getTime() - 13 * DAY));

    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ben)).toEqual([]);
    expect(sentTo(cy)).toEqual([]);
    expect(sentTo(ana)[0]!.vars["poolNames"]).toEqual(["Production"]);
  });

  test("two runs at once tell each person once between them", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    const ben: User = person("Ben");
    ownsPool(pool, [ana, ben]);

    deliveries.interleave(true);
    const at: Date = new Date(EXPIRES_AT.getTime() - 13 * DAY);
    clock = at;

    await Promise.all([
      XcpNgApiTokenExpiry.warnExpiringTokens({ now: at }),
      XcpNgApiTokenExpiry.warnExpiringTokens({ now: at }),
    ]);

    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ben)).toHaveLength(1);
    expect(world.feed).toHaveLength(1);
  });
});

describe("told once, however the worker stops", () => {
  test("stopped while telling: the next run tells the person it left, once, and the one it told never again", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    const ben: User = person("Ben");
    ownsPool(pool, [ana, ben]);

    const at: Date = new Date(EXPIRES_AT.getTime() - 13 * DAY);
    deliveries.stopAt({
      statement: "startTelling",
      userId: ben.id!.toString(),
    });
    clock = at;
    void XcpNgApiTokenExpiry.warnExpiringTokens({ now: at });

    await settle();

    expect(deliveries.stops()).toBe(1);
    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ben)).toEqual([]);

    // The runs after it take up what it left.
    await runAt(new Date(at.getTime() + HOUR));
    await runAt(new Date(at.getTime() + 2 * HOUR));

    expect(sentTo(ana)).toHaveLength(1);
    expect(sentTo(ben)).toHaveLength(1);
    expect(
      deliveries.rows.filter(
        (row: { kind: OwnerNotificationKind }): boolean => {
          return row.kind === OwnerNotificationKind.XcpNgApiTokenExpiring;
        },
      ),
    ).toHaveLength(2);
  });

  test("stopped part way, then the token was replaced: the person it left is never told", async () => {
    const connection: ConnectionRow = addConnection();
    const pool: PoolRow = addPool(connection, "Production");
    const ana: User = person("Ana");
    const ben: User = person("Ben");
    ownsPool(pool, [ana, ben]);

    const at: Date = new Date(EXPIRES_AT.getTime() - 13 * DAY);
    deliveries.stopAt({
      statement: "startTelling",
      userId: ben.id!.toString(),
    });
    clock = at;
    void XcpNgApiTokenExpiry.warnExpiringTokens({ now: at });

    await settle();

    connection.apiTokenExpiresAt = null;
    connection.apiTokenExpiryWarnedAt = null;

    await runAt(new Date(at.getTime() + HOUR));

    expect(sentTo(ben)).toEqual([]);
  });
});
