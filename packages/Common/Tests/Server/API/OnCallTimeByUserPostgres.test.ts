/*
 * Must stay the first import: the Dashboard's client builds its API URL from
 * HOST when UI/Config loads, and the Postgres Schema Drift job has no
 * config.env.
 */
import "../../UI/Utils/API/DashboardHost";
import OnCallTimeByUserApi, {
  OnCallTimeOfUser,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/TimeLog/OnCallTimeByUserApi";
import OnCallDutyPolicyTimeLogAPI from "../../../Server/API/OnCallDutyPolicyTimeLogAPI";
import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import OnCallDutyPolicyTimeLogService from "../../../Server/Services/OnCallDutyPolicyTimeLogService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import Entities from "../../../Models/DatabaseModels/Index";
import OnCallDutyPolicyTimeLog from "../../../Models/DatabaseModels/OnCallDutyPolicyTimeLog";
import User from "../../../Models/DatabaseModels/User";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import GreaterThanOrNull from "../../../Types/BaseDatabase/GreaterThanOrNull";
import LessThan from "../../../Types/BaseDatabase/LessThan";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import {
  getMinutesOnCallInRange,
  OnCallStint,
  OnCallTimeRange,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeInRange";
import Permission from "../../../Types/Permission";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import { getJestSpyOn } from "../../Spy";
import DashboardRequestsOverHttp, {
  SentRequest,
} from "../TestingUtils/DashboardRequestsOverHttp";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import express from "express";
import type { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * USER ON-CALL TIME, OVER HTTP, AGAINST A MIGRATED POSTGRES (#12444).
 *
 * On-Call → Reports → User On-Call Time, for January 2026 in a project
 * where one person was on call in 12,000 stints - more than one page of
 * the report's read held, and more than the server holds of a person
 * before it merges them - and 44 others were on call too: through two
 * policies at once, from before the range, past its end, still going on,
 * in another project. Read two ways, each through the Dashboard's own
 * client (ModelAPI, axios) over HTTP (DashboardRequestsOverHttp) to the
 * real user middleware, which reads the reader's team and permission rows
 * from the tables below, the real routes, the permission layer, TypeORM
 * and Postgres:
 *
 *   - as the report read it until #12444: every time log of the range,
 *     each joined to its person, 10,000 a page through
 *     POST /on-call-duty-policy-time-log/get-list, added up in the browser;
 *   - as it reads it now: OnCallTimeByUserApi, which sends the range to
 *     POST /on-call-duty-policy-time-log/minutes-by-user.
 *
 * Every person is listed with the same minutes, in the same order, both
 * ways: for a member who reads every time log, and for one whose team
 * reads only the logs of the policies it owns (Owned scope, through the
 * policy: @OwnedThrough). One who may read no time log is refused both
 * ways. One request where there were two, and kilobytes where there were
 * megabytes.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to, e.g. from packages/Common:
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/OnCallTimeByUserPostgres.test.ts --forceExit
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. The tables it
 * writes are copied from public into a uniquely named schema that is
 * dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

// The data source below is built here; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

jest.mock("isolated-vm", () => {
  return {};
});

jest.setTimeout(10 * 60 * 1000);

// The tables this suite writes; every other table is read, empty, from public.
const TABLES: Array<string> = [
  "User",
  "Project",
  "Team",
  "TeamMember",
  "TeamPermission",
  "TeamPermissionLabel",
  "Label",
  "OnCallDutyPolicy",
  "OnCallDutyPolicyOwnerUser",
  "OnCallDutyPolicyOwnerTeam",
  "OnCallDutyPolicyTimeLog",
];

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

/*
 * January 2026: long past, so a stint still going on counts up to the
 * range's end both ways, whenever the suite runs.
 */
const RANGE: OnCallTimeRange = {
  startsAt: new Date("2026-01-01T00:00:00.000Z"),
  endsAt: new Date("2026-02-01T00:00:00.000Z"),
};

function day(days: number, milliseconds: number = 0): Date {
  return new Date(RANGE.startsAt.getTime() + days * DAY + milliseconds);
}

// One person's stints: more than a page of the report's read (LIMIT_MAX).
const BUSY_STINTS: number = 12000;
// Everyone else on call, and their stints each.
const OTHER_PEOPLE: number = 40;
const STINTS_EACH: number = 25;

// The suites' seeded generator: the same stints on every run.
const random: SeededRandom = seededRandom(12444);

// A row of the report: who, and how long.
interface ReportRow {
  userId: string;
  name: string;
  email: string;
  minutes: number;
}

interface ReportRead {
  rows: Array<ReportRow>;
  // The answers' sizes as they went over the wire, uncompressed.
  bytes: number;
  requests: Array<SentRequest>;
}

describePostgres(
  "User On-Call Time, added up on the server, against migrated Postgres (#12444)",
  () => {
    const schema: string = `on_call_time_by_user_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;

    let database: DataSource;
    let server: DashboardRequestsOverHttp;

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();

    // Reads every time log of the project.
    const memberId: ObjectID = ObjectID.generate();
    // Reads the time logs of the policies they own: Primary's.
    const ownerId: ObjectID = ObjectID.generate();
    // Reads incidents, and no time log.
    const strangerId: ObjectID = ObjectID.generate();

    const primaryPolicyId: ObjectID = ObjectID.generate();
    const secondaryPolicyId: ObjectID = ObjectID.generate();
    const otherProjectPolicyId: ObjectID = ObjectID.generate();

    const adaId: ObjectID = ObjectID.generate();
    const graceId: ObjectID = ObjectID.generate();
    const linusId: ObjectID = ObjectID.generate();
    const barbaraId: ObjectID = ObjectID.generate();
    const busyId: ObjectID = ObjectID.generate();

    // Who the requests are sent as.
    let readerId: ObjectID = memberId;

    const insert: (
      table: string,
      row: Dictionary<unknown>,
    ) => Promise<void> = async (
      table: string,
      row: Dictionary<unknown>,
    ): Promise<void> => {
      const columns: Array<string> = Object.keys(row);

      await database.query(
        `INSERT INTO "${schema}"."${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          const value: unknown = row[column];

          return value instanceof ObjectID ? value.toString() : value;
        }),
      );
    };

    const insertPerson: (id: ObjectID, name: string) => Promise<void> = async (
      id: ObjectID,
      name: string,
    ): Promise<void> => {
      await insert("User", {
        _id: id,
        name: name,
        email: `${id.toString()}@example.com`,
        slug: id.toString(),
        version: 1,
      });
    };

    interface Stint {
      userId: ObjectID;
      policyId: ObjectID;
      startsAt: Date;
      endsAt: Date | null;
      inProject?: ObjectID | undefined;
    }

    // Stints, many to a statement.
    const insertStints: (stints: Array<Stint>) => Promise<void> = async (
      stints: Array<Stint>,
    ): Promise<void> => {
      for (let start: number = 0; start < stints.length; start += 5000) {
        const chunk: Array<Stint> = stints.slice(start, start + 5000);

        await database.query(
          `INSERT INTO "${schema}"."OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "userId", "startsAt", "endsAt")
           SELECT gen_random_uuid(), 1, project_id, policy_id, user_id, starts_at, ends_at
           FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::timestamptz[], $5::timestamptz[])
             AS stint(project_id, policy_id, user_id, starts_at, ends_at)`,
          [
            chunk.map((stint: Stint): string => {
              return (stint.inProject || projectId).toString();
            }),
            chunk.map((stint: Stint): string => {
              return stint.policyId.toString();
            }),
            chunk.map((stint: Stint): string => {
              return stint.userId.toString();
            }),
            chunk.map((stint: Stint): string => {
              return stint.startsAt.toISOString();
            }),
            chunk.map((stint: Stint): string | null => {
              return stint.endsAt ? stint.endsAt.toISOString() : null;
            }),
          ],
        );
      }
    };

    const answersOf: (
      method: string,
      path: string,
      since: number,
    ) => Array<SentRequest> = (
      method: string,
      path: string,
      since: number,
    ): Array<SentRequest> => {
      return server.requests.slice(since).filter((sent: SentRequest) => {
        return (
          sent.method === method && sent.path.split("?")[0] === `/api${path}`
        );
      });
    };

    const bytesOf: (sent: Array<SentRequest>) => number = (
      sent: Array<SentRequest>,
    ): number => {
      return sent.reduce((total: number, request: SentRequest): number => {
        expect(request.status).toBe(200);

        const length: number = Number(request.headers["content-length"]);

        return (
          total +
          (Number.isFinite(length)
            ? length
            : Buffer.byteLength(JSON.stringify(request.answer)))
        );
      }, 0);
    };

    /*
     * As the report read it until #12444 (OnCallDutyTimeLogTable, as it
     * was), line for line: the logs that overlap the range, each joined to
     * its person, page by page; grouped by person as it first met each;
     * each person's minutes through getMinutesOnCallInRange.
     */
    const readAsTheReportDid: () => Promise<ReportRead> =
      async (): Promise<ReportRead> => {
        const since: number = server.requests.length;
        const timeLogs: Array<OnCallDutyPolicyTimeLog> = [];

        for (let skip: number = 0; ; skip += LIMIT_MAX) {
          const page: ListResult<OnCallDutyPolicyTimeLog> =
            await ModelAPI.getList<OnCallDutyPolicyTimeLog>({
              modelType: OnCallDutyPolicyTimeLog,
              query: {
                projectId: projectId,
                startsAt: new LessThan<Date>(RANGE.endsAt),
                endsAt: new GreaterThanOrNull<Date>(RANGE.startsAt),
              },
              select: {
                user: {
                  _id: true,
                  name: true,
                  email: true,
                  profilePictureId: true,
                },
                startsAt: true,
                endsAt: true,
              },
              skip: skip,
              limit: LIMIT_MAX,
              sort: {
                startsAt: SortOrder.Ascending,
                _id: SortOrder.Ascending,
              },
            });

          timeLogs.push(...page.data);

          if (page.data.length < LIMIT_MAX) {
            break;
          }
        }

        const userTimeLogs: Map<
          string,
          Array<OnCallDutyPolicyTimeLog>
        > = new Map();
        const userMap: Map<string, User> = new Map<string, User>();

        timeLogs.forEach((timeLog: OnCallDutyPolicyTimeLog) => {
          const userId: string | undefined = timeLog.user?.id?.toString();

          if (!userId || !timeLog.startsAt) {
            return;
          }

          if (!userTimeLogs.has(userId)) {
            userTimeLogs.set(userId, []);
            userMap.set(userId, timeLog.user!);
          }
          userTimeLogs.get(userId)!.push(timeLog);
        });

        const now: Date = OneUptimeDate.getCurrentDate();
        const rows: Array<ReportRow> = [];

        userTimeLogs.forEach(
          (logs: Array<OnCallDutyPolicyTimeLog>, userId: string) => {
            const user: User = userMap.get(userId)!;

            rows.push({
              userId,
              name: user.name?.toString() || "",
              email: user.email?.toString() || "",
              minutes: getMinutesOnCallInRange({
                stints: logs.map(
                  (log: OnCallDutyPolicyTimeLog): OnCallStint => {
                    return { startsAt: log.startsAt!, endsAt: log.endsAt };
                  },
                ),
                range: RANGE,
                now: now,
              }),
            });
          },
        );

        const sent: Array<SentRequest> = answersOf(
          "POST",
          "/on-call-duty-policy-time-log/get-list",
          since,
        );

        return { rows, bytes: bytesOf(sent), requests: sent };
      };

    // As the report reads it now: its own client, as the report calls it.
    const readAsTheReportDoes: () => Promise<ReportRead> =
      async (): Promise<ReportRead> => {
        const since: number = server.requests.length;

        const minutesByUser: Array<OnCallTimeOfUser> =
          await OnCallTimeByUserApi.fetchMinutesByUser({
            projectId: projectId,
            range: RANGE,
          });

        const sent: Array<SentRequest> = answersOf(
          "POST",
          "/on-call-duty-policy-time-log/minutes-by-user",
          since,
        );

        return {
          rows: minutesByUser.map((entry: OnCallTimeOfUser): ReportRow => {
            return {
              userId: entry.user.id!.toString(),
              name: entry.user.name?.toString() || "",
              email: entry.user.email?.toString() || "",
              minutes: entry.minutes,
            };
          }),
          bytes: bytesOf(sent),
          requests: sent,
        };
      };

    const minutesOf: (
      read: ReportRead,
      userId: ObjectID,
    ) => number | undefined = (
      read: ReportRead,
      userId: ObjectID,
    ): number | undefined => {
      return read.rows.find((row: ReportRow): boolean => {
        return row.userId === userId.toString();
      })?.minutes;
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host: process.env["PICKER_SEARCH_TEST_DATABASE_HOST"] || "localhost",
        port: Number(process.env["PICKER_SEARCH_TEST_DATABASE_PORT"] || "5400"),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["PICKER_SEARCH_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        /*
         * No schema of its own: table names stay unqualified, so the tables
         * copied into the test schema are found first, and every other table
         * a read touches is found, empty, in public.
         */
        synchronize: false,
        logging: ["error"],
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      getJestSpyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      getJestSpyOn(PostgresAppInstance, "getDataSource").mockReturnValue(
        database,
      );

      // The session token names the reader; it is not a signed token here.
      getJestSpyOn(JSONWebToken, "decode").mockImplementation(((
        token: string,
      ): JSONWebTokenData => {
        return {
          userId: new ObjectID(token),
          isMasterAdmin: false,
          isGlobalLogin: true,
        } as JSONWebTokenData;
      }) as never);

      // Permissions are read from the tables every time: nothing is cached.
      getJestSpyOn(GlobalCache, "getJSONObject").mockResolvedValue(
        null as never,
      );
      getJestSpyOn(GlobalCache, "setJSON").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(GlobalCache, "deleteKey").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(RealtimeAccessChanges, "announce").mockReturnValue(
        undefined as never,
      );
      getJestSpyOn(UserService, "isUserBlocked").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(UserService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "updateLastActive").mockResolvedValue(
        undefined as never,
      );
      getJestSpyOn(ProjectService, "getRequireSsoForLogin").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(ProjectService, "isProjectBlocked").mockResolvedValue(
        false as never,
      );
      getJestSpyOn(
        GlobalConfigService,
        "getRequireSsoForLogin",
      ).mockResolvedValue(false as never);
      getJestSpyOn(Semaphore, "lock").mockImplementation((async (data: {
        key: string;
        namespace: string;
      }): Promise<unknown> => {
        return { key: data.key, namespace: data.namespace };
      }) as never);
      getJestSpyOn(Semaphore, "release").mockResolvedValue(undefined as never);
      getJestSpyOn(CacheGenerations.prototype, "bump").mockResolvedValue(
        undefined as never,
      );

      // The Dashboard's side: the reader is in the project.
      getJestSpyOn(ModelAPI, "getCommonHeaders").mockReturnValue({
        tenantid: projectId.toString(),
      } as never);
      getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
        projectId,
      );
      getJestSpyOn(PermissionGate, "check").mockReturnValue({
        isAllowed: true,
      } as never);

      for (const [id, name] of [
        [projectId, "Harbour logistics"],
        [otherProjectId, "Another project"],
      ] as Array<[ObjectID, string]>) {
        await insert("Project", {
          _id: id,
          name: name,
          slug: id.toString(),
          version: 1,
        });
      }

      for (const [id, name, inProject] of [
        [primaryPolicyId, "Primary", projectId],
        [secondaryPolicyId, "Secondary", projectId],
        [otherProjectPolicyId, "Another project's", otherProjectId],
      ] as Array<[ObjectID, string, ObjectID]>) {
        await insert("OnCallDutyPolicy", {
          _id: id,
          projectId: inProject,
          name: name,
          slug: id.toString(),
          version: 1,
        });
      }

      // The readers: a team each, holding one permission.
      for (const [userId, permission, scope] of [
        [memberId, Permission.ProjectMember, PermissionScope.All],
        [
          ownerId,
          Permission.ReadOnCallDutyPolicyTimeLog,
          PermissionScope.Owned,
        ],
        [strangerId, Permission.ReadProjectIncident, PermissionScope.All],
      ] as Array<[ObjectID, Permission, PermissionScope]>) {
        const teamId: ObjectID = ObjectID.generate();

        await insertPerson(userId, "Synthetic Reader");
        await insert("Team", {
          _id: teamId,
          projectId: projectId,
          name: `Team of ${userId.toString()}`,
          slug: teamId.toString(),
          version: 1,
        });
        await insert("TeamMember", {
          _id: ObjectID.generate(),
          projectId: projectId,
          teamId: teamId,
          userId: userId,
          hasAcceptedInvitation: true,
          version: 1,
        });
        await insert("TeamPermission", {
          _id: ObjectID.generate(),
          projectId: projectId,
          teamId: teamId,
          permission: permission,
          isBlockPermission: false,
          scope: scope,
          version: 1,
        });
      }

      // The owner owns Primary.
      await insert("OnCallDutyPolicyOwnerUser", {
        _id: ObjectID.generate(),
        projectId: projectId,
        onCallDutyPolicyId: primaryPolicyId,
        userId: ownerId,
        version: 1,
      });

      UserPermissionUtil.clearL1Cache();

      // The people on call.
      for (const [id, name] of [
        [adaId, "Ada Lovelace"],
        [graceId, "Grace Hopper"],
        [linusId, "Linus Torvalds"],
        [barbaraId, "Barbara Liskov"],
        [busyId, "Busy Bee"],
      ] as Array<[ObjectID, string]>) {
        await insertPerson(id, name);
      }

      const stints: Array<Stint> = [
        // Ada: through two policies at once, and a stint that touches the next.
        {
          userId: adaId,
          policyId: primaryPolicyId,
          startsAt: day(2),
          endsAt: day(4),
        },
        {
          userId: adaId,
          policyId: secondaryPolicyId,
          startsAt: day(3),
          endsAt: day(5),
        },
        {
          userId: adaId,
          policyId: primaryPolicyId,
          startsAt: day(5),
          endsAt: day(6, 30 * 1000),
        },
        // Ada: a stint that ended before the range, and one in another project.
        {
          userId: adaId,
          policyId: primaryPolicyId,
          startsAt: day(-10),
          endsAt: day(-5),
        },
        {
          userId: adaId,
          policyId: otherProjectPolicyId,
          startsAt: day(10),
          endsAt: day(12),
          inProject: otherProjectId,
        },
        // Grace: from before the range into it, and on call still.
        {
          userId: graceId,
          policyId: secondaryPolicyId,
          startsAt: day(-3),
          endsAt: day(1, 59 * 1000),
        },
        {
          userId: graceId,
          policyId: primaryPolicyId,
          startsAt: day(30),
          endsAt: null,
        },
        // Linus: past the range's end.
        {
          userId: linusId,
          policyId: secondaryPolicyId,
          startsAt: day(31, -HOUR),
          endsAt: day(33),
        },
        // Barbara: two stints at the same start.
        {
          userId: barbaraId,
          policyId: primaryPolicyId,
          startsAt: day(10),
          endsAt: day(11),
        },
        {
          userId: barbaraId,
          policyId: primaryPolicyId,
          startsAt: day(10),
          endsAt: day(10, HOUR),
        },
      ];

      /*
       * Busy Bee: 12,000 stints of Secondary, a few minutes each and three
       * minutes apart - most overlap the one before, some leave a gap.
       */
      for (let index: number = 0; index < BUSY_STINTS; index++) {
        const startsAt: Date = day(0, 12 * HOUR + index * 3 * MINUTE);

        stints.push({
          userId: busyId,
          policyId: secondaryPolicyId,
          startsAt: new Date(startsAt.getTime() + random(30 * 1000)),
          endsAt: new Date(
            startsAt.getTime() + MINUTE + random(4 * MINUTE + 1000),
          ),
        });
      }

      // Forty more people, on either policy, over the whole month and past it.
      for (let person: number = 0; person < OTHER_PEOPLE; person++) {
        const userId: ObjectID = ObjectID.generate();

        await insertPerson(userId, `On-call person ${person + 1}`);

        for (let index: number = 0; index < STINTS_EACH; index++) {
          const startsAt: Date = day(-2, random(35 * DAY));

          stints.push({
            userId: userId,
            policyId: random(2) === 0 ? primaryPolicyId : secondaryPolicyId,
            startsAt: startsAt,
            endsAt:
              random(50) === 0
                ? null
                : new Date(startsAt.getTime() + random(3 * DAY) + 1),
          });
        }
      }

      await insertStints(stints);
      await database.query(`ANALYZE "${schema}"."OnCallDutyPolicyTimeLog"`);

      // The reader's session, as the browser's cookie carries it.
      const session: ExpressRouter =
        express.Router() as unknown as ExpressRouter;

      session.use(
        (req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
          req.headers["authorization"] = `Bearer ${readerId.toString()}`;
          req.headers["tenantid"] = projectId.toString();
          next();
        },
      );

      server = new DashboardRequestsOverHttp();
      await server.start([
        session,
        new OnCallDutyPolicyTimeLogAPI().getRouter(),
      ]);
    });

    afterAll(async () => {
      await server?.stop();
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    test("a member is shown every person with the same minutes, in the same order, as when the report read every stint - in one request of kilobytes, where two came to megabytes", async () => {
      readerId = memberId;

      let startedAt: number = Date.now();
      const before: ReportRead = await readAsTheReportDid();
      const beforeMs: number = Date.now() - startedAt;

      startedAt = Date.now();
      const now: ReportRead = await readAsTheReportDoes();
      const nowMs: number = Date.now() - startedAt;

      expect(now.rows).toEqual(before.rows);

      // Everyone on call in the range, and nobody else.
      expect(now.rows).toHaveLength(5 + OTHER_PEOPLE);

      // Worked out by hand.
      expect(minutesOf(now, adaId)).toBe(4 * 24 * 60);
      expect(minutesOf(now, graceId)).toBe(2 * 24 * 60);
      expect(minutesOf(now, linusId)).toBe(60);
      expect(minutesOf(now, barbaraId)).toBe(24 * 60);
      expect(minutesOf(now, busyId)).toBeGreaterThan(10 * 24 * 60);

      // The sizes, in the log, to compare a run with the issue's numbers.
      process.stdout.write(
        `\n[user on-call time] ${BUSY_STINTS + OTHER_PEOPLE * STINTS_EACH + 10} stints: the report's read ${before.bytes} bytes in ${before.requests.length} requests, ${beforeMs} ms; the answer ${now.bytes} bytes in ${now.requests.length} request, ${nowMs} ms\n`,
      );

      // Two pages of stints, each joined to its person; one answer of a row a person.
      expect(before.requests).toHaveLength(2);
      expect(now.requests).toHaveLength(1);
      expect(before.bytes).toBeGreaterThan(2 * 1024 * 1024);
      expect(now.bytes).toBeLessThan(16 * 1024);
    });

    test("the server reads each stint's person and times, past the last id read, and each person once", async () => {
      readerId = memberId;

      const timeLogReads: SpyInstance<
        typeof OnCallDutyPolicyTimeLogService.findBy
      > = jest.spyOn(OnCallDutyPolicyTimeLogService, "findBy");
      const userReads: SpyInstance<typeof UserService.findBy> = jest.spyOn(
        UserService,
        "findBy",
      );

      try {
        await readAsTheReportDoes();

        // Two batches: 10,000 stints, then the rest past the last id of the first.
        expect(timeLogReads).toHaveBeenCalledTimes(2);

        for (const call of timeLogReads.mock.calls) {
          expect(Object.keys(call[0].select || {}).sort()).toEqual(
            ["_id", "endsAt", "startsAt", "userId"].sort(),
          );
          expect(call[0].sort).toEqual({ _id: SortOrder.Ascending });
          expect(call[0].skip).toBe(0);
        }

        // The people: once, the 45 of them.
        const peopleReads: Array<Parameters<typeof UserService.findBy>[0]> =
          userReads.mock.calls
            .map((call: Parameters<typeof UserService.findBy>) => {
              return call[0];
            })
            .filter((read: Parameters<typeof UserService.findBy>[0]) => {
              return Boolean(
                (read.select as Dictionary<unknown> | undefined)?.[
                  "profilePictureId"
                ],
              );
            });

        expect(peopleReads).toHaveLength(1);
        expect(peopleReads[0]!.limit).toBe(5 + OTHER_PEOPLE);
      } finally {
        timeLogReads.mockRestore();
        userReads.mockRestore();
      }
    });

    test("a reader whose team reads only the time logs of the policies it owns is shown what that read gave them: Primary's", async () => {
      readerId = ownerId;

      const before: ReportRead = await readAsTheReportDid();
      const now: ReportRead = await readAsTheReportDoes();

      expect(now.rows).toEqual(before.rows);

      // Ada's time through Secondary is not theirs to see, nor is Linus's or Busy Bee's.
      expect(minutesOf(now, adaId)).toBe(3 * 24 * 60);
      expect(minutesOf(now, graceId)).toBe(24 * 60);
      expect(minutesOf(now, barbaraId)).toBe(24 * 60);
      expect(minutesOf(now, linusId)).toBeUndefined();
      expect(minutesOf(now, busyId)).toBeUndefined();

      // The member's view has more people in it.
      readerId = memberId;
      const member: ReportRead = await readAsTheReportDoes();

      expect(now.rows.length).toBeLessThan(member.rows.length);
      expect(now.rows.length).toBeGreaterThan(3);
    });

    test("a reader who may read no time log is refused both ways, and told why", async () => {
      readerId = strangerId;

      await expect(readAsTheReportDid()).rejects.toBeDefined();

      let refusal: unknown = undefined;

      try {
        await readAsTheReportDoes();
      } catch (error) {
        refusal = error;
      }

      expect(refusal).toBeInstanceOf(HTTPErrorResponse);
      expect((refusal as HTTPErrorResponse).message).toBe(
        "You do not have permission to read this project's on-call time logs.",
      );
    });
  },
);
