/*
 * A PROBE'S SNMP TRAP RECEIVER SYNC, COUNTED IN STATEMENTS, ON POSTGRES
 * (OneUptime issue #12308).
 *
 * Every probe posts its trap receiver's report to POST
 * /probe/snmp-trap/receiver every thirty seconds and is handed back its
 * SNMPv3 users. That used to cost Postgres every time - the users read
 * from the probe's devices, credential profiles and sites, and the report
 * written - for every probe, whether anything had changed or not. Now:
 *
 *   - a probe whose receiver and users did not change costs no statement:
 *     its users come from the read made under the generation that still
 *     stands, and a report that says what its last one did is not written;
 *   - a write of what its users are read from starts a new generation
 *     (SnmpTrapReceiverUsersGeneration) in the write's own hook - here the
 *     real hooks, whose reads run on Postgres - and the probe's next sync
 *     reads them again and hands over the change;
 *   - a poll's own writes start none.
 *
 * The whole path is the real one: the route on the mocked router, the
 * shared read of the users, the users read itself, the report written, the
 * services' hooks. Valkey stands in as a map of the test's (what was last
 * written for a probe) and the generations' shared parts as counters
 * (CacheGenerations.get and bump), which is what a real Valkey keeps for
 * them; SnmpTrapReceiverUsersGenerationValkey holds them against a real
 * one. Every statement a sync sends is counted at the query runner.
 *
 * Opt in with RUN_POSTGRES_SNMP_TRAP_RECEIVER_SYNC_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check
 * (.github/workflows/postgres-schema-drift.yaml runs it). The tables'
 * STRUCTURE is cloned into a unique schema (search_path holds only that
 * schema), dropped afterwards; every row is synthetic. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * SNMP_TRAP_RECEIVER_SYNC_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * SNMP_TRAP_RECEIVER_SYNC_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400, Scripts/Dev/docker-compose.dev.yml).
 */

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Entities from "Common/Models/DatabaseModels/Index";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkSnmpCredentialProfile from "Common/Models/DatabaseModels/NetworkSnmpCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import CacheGenerations from "Common/Server/Infrastructure/CacheGenerations";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import NetworkSnmpCredentialProfileService from "Common/Server/Services/NetworkSnmpCredentialProfileService";
import { OnUpdate } from "Common/Server/Types/Database/Hooks";
import UpdateBy from "Common/Server/Types/Database/UpdateBy";
import logger from "Common/Server/Utils/Logger";
import SnmpTrapReceiverUsers from "Common/Server/Utils/Monitor/SnmpTrapReceiverUsers";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  SnmpTrapReceiverReport,
  SnmpTrapReceiverUser,
  SnmpTrapRefusalReason,
} from "Common/Types/Probe/SnmpTrapReceiver";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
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
import type { Mock } from "jest-mock";
import { DataSource } from "Common/node_modules/typeorm";
import { PostgresQueryRunner } from "Common/node_modules/typeorm/driver/postgres/PostgresQueryRunner";
// The route itself: registered on the mocked router as it loads, after the router is.
import "../../FeatureSet/Telemetry/API/ProbeIngest/SnmpTrapReceiver";

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SNMP_TRAP_RECEIVER_SYNC_TESTS"] === "true"
    ? describe
    : describe.skip;

// A statement that waits on a lock fails instead of hanging the suite.
const LOCK_TIMEOUT_MS: number = 5000;

const TABLES: ReadonlyArray<string> = [
  "Project",
  "Probe",
  "NetworkSnmpCredentialProfile",
  "NetworkSite",
  "NetworkDevice",
  "GlobalProbeSnmpTrapReport",
];

const DASHES: RegExp = /-/g;

const URI: string = "/probe/snmp-trap/receiver";

type RouteStep = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type UpdateHook<T extends DatabaseBaseModel> = (
  onUpdate: OnUpdate<T>,
  updatedItemIds: Array<ObjectID>,
) => Promise<unknown>;

// What the probe's receiver says while nothing happens.
const QUIET: SnmpTrapReceiverReport = {
  isEnabled: true,
  port: 162,
  engineId: "8000B98380A1B2C3D4E5F60718293A4B",
  userCount: 2,
  refusals: [],
};

// The one Valkey call the report keeping makes, kept for its time.
class FakeValkey {
  public readonly values: Map<string, string> = new Map();

  public async get(key: string): Promise<string | null> {
    return this.values.get(key) ?? null;
  }

  public async set(key: string, value: string): Promise<"OK"> {
    this.values.set(key, value);
    return "OK";
  }
}

interface Sync {
  answer: JSONObject;
  statements: Array<string>;
}

describePostgres(
  "a probe's SNMP trap receiver sync, on Postgres (#12308)",
  () => {
    const schema: string = `snmp_trap_receiver_sync_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;
    let database: DataSource;

    const PROJECT: ObjectID = ObjectID.generate();
    const PROBE: ObjectID = ObjectID.generate();
    const OTHER_PROBE: ObjectID = ObjectID.generate();
    const PROFILE: ObjectID = ObjectID.generate();
    const SITE: ObjectID = ObjectID.generate();

    // The statements of the sync under way; null between syncs.
    let statements: Array<string> | null = null;
    // The generations' shared parts, as Valkey keeps them: a counter a key.
    let tokens: Map<string, number>;
    let valkey: FakeValkey;
    let usersRead: Mock;

    const sendJson: Mock = (
      Response as unknown as { sendJsonObjectResponse: Mock }
    ).sendJsonObjectResponse;

    async function insert(
      table: string,
      row: Record<string, unknown>,
    ): Promise<void> {
      const columns: Array<string> = Object.keys(row);

      await database.query(
        `INSERT INTO "${table}" (${columns
          .map((column: string): string => {
            return `"${column}"`;
          })
          .join(", ")}) VALUES (${columns
          .map((_column: string, index: number): string => {
            return `$${index + 1}`;
          })
          .join(", ")})`,
        columns.map((column: string): unknown => {
          return row[column];
        }),
      );
    }

    async function addDevice(row: Record<string, unknown>): Promise<ObjectID> {
      const id: ObjectID = ObjectID.generate();

      await insert("NetworkDevice", {
        _id: id.toString(),
        projectId: PROJECT.toString(),
        probeId: PROBE.toString(),
        name: `device ${id.toString()}`,
        ...row,
      });

      return id;
    }

    // One sync of the probe's receiver, through the route, its statements counted.
    async function sync(
      probe: ObjectID,
      report: SnmpTrapReceiverReport = QUIET,
    ): Promise<Sync> {
      const route: { handlerFunction: RouteStep } = mockRouter.match(
        "post",
        URI,
      );
      const next: Mock = jest.fn();
      const answered: number = sendJson.mock.calls.length;
      const sent: Array<string> = [];

      statements = sent;

      try {
        await route.handlerFunction(
          {
            body: { snmpTrapReceiver: report as unknown as JSONObject },
            probe: new Probe(probe),
          } as unknown as ExpressRequest,
          {} as ExpressResponse,
          next as unknown as NextFunction,
        );
      } finally {
        statements = null;
      }

      expect(next).not.toHaveBeenCalled();
      expect(sendJson.mock.calls).toHaveLength(answered + 1);

      return {
        answer: sendJson.mock.calls[answered]![2] as JSONObject,
        statements: sent,
      };
    }

    function usersIn(answer: JSONObject): Array<SnmpTrapReceiverUser> {
      return answer["users"] as unknown as Array<SnmpTrapReceiverUser>;
    }

    function authKeyOf(
      answer: JSONObject,
      userName: string,
    ): string | undefined {
      return usersIn(answer).find((user: SnmpTrapReceiverUser): boolean => {
        return user.userName === userName;
      })?.authKey;
    }

    function onUpdate<T extends DatabaseBaseModel>(
      data: Record<string, unknown>,
      carryForward: unknown = null,
    ): OnUpdate<T> {
      return {
        updateBy: {
          query: {},
          data: data,
          props: { isRoot: true },
        } as unknown as UpdateBy<T>,
        carryForward: carryForward,
      };
    }

    async function storedReport(probe: ObjectID): Promise<unknown> {
      const rows: Array<{ snmpTrapReceiver: unknown }> = await database.query(
        `SELECT "snmpTrapReceiver" FROM "Probe" WHERE "_id" = $1`,
        [probe.toString()],
      );

      return rows[0]?.snmpTrapReceiver;
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["SNMP_TRAP_RECEIVER_SYNC_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["SNMP_TRAP_RECEIVER_SYNC_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SNMP_TRAP_RECEIVER_SYNC_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: {
          options: `-c search_path=${schema} -c lock_timeout=${LOCK_TIMEOUT_MS}`,
          max: 4,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );

        // A fixture names only what the statements touch.
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'
           AND column_name NOT IN ('_id', 'isGlobalProbe', 'isBlocked')`,
          [schema, table],
        );

        for (const column of columns) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);

      await insert("Project", {
        _id: PROJECT.toString(),
        name: "acme",
        isBlocked: false,
      });

      for (const [id, name] of [
        [PROBE, "branch probe"],
        [OTHER_PROBE, "datacenter probe"],
      ] as Array<[ObjectID, string]>) {
        await insert("Probe", {
          _id: id.toString(),
          projectId: PROJECT.toString(),
          isGlobalProbe: false,
          name: name,
        });
      }

      await insert("NetworkSnmpCredentialProfile", {
        _id: PROFILE.toString(),
        projectId: PROJECT.toString(),
        name: "branch traps",
        snmpVersion: "V3",
        snmpV3SecurityLevel: "authPriv",
        snmpV3Username: "branch-traps",
        snmpV3AuthProtocol: "SHA256",
        snmpV3AuthKey: "branch-auth-passphrase",
        snmpV3PrivProtocol: "AES256",
        snmpV3PrivKey: "branch-priv-passphrase",
      });

      // The branch site: its Default Probe is the probe, its default profile the one above.
      await insert("NetworkSite", {
        _id: SITE.toString(),
        projectId: PROJECT.toString(),
        name: "branch office",
        probeId: PROBE.toString(),
        snmpCredentialProfileId: PROFILE.toString(),
      });
    });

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

      valkey = new FakeValkey();
      tokens = new Map();
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest
        .spyOn(Redis, "getClient")
        .mockReturnValue(valkey as unknown as ClientType);
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (key: string): Promise<string> => {
          return `token-${tokens.get(key) || 0}.0`;
        });
      jest
        .spyOn(CacheGenerations.prototype, "bump")
        .mockImplementation(async (keys: Array<string>): Promise<void> => {
          for (const key of keys) {
            tokens.set(key, (tokens.get(key) || 0) + 1);
          }
        });

      const query: PostgresQueryRunner["query"] =
        PostgresQueryRunner.prototype.query;

      jest
        .spyOn(PostgresQueryRunner.prototype, "query")
        .mockImplementation(async function (
          this: PostgresQueryRunner,
          sql: string,
          parameters?: Array<unknown>,
          useStructuredResult?: boolean,
        ): Promise<unknown> {
          statements?.push(sql);

          return query.call(
            this,
            sql,
            parameters,
            useStructuredResult as false,
          );
        } as never);

      usersRead = jest.spyOn(
        SnmpTrapReceiverUsers,
        "readUsersForProbe",
      ) as unknown as Mock;

      await database.query(`DELETE FROM "NetworkDevice"`);
      await database.query(`UPDATE "Probe" SET "snmpTrapReceiver" = NULL`);
      await database.query(
        `UPDATE "NetworkSnmpCredentialProfile" SET "snmpV3AuthKey" = 'branch-auth-passphrase'`,
      );

      // The branch's two switches: one with its own credential, one through the profile.
      await addDevice({
        hostname: "10.30.0.1",
        snmpVersion: "V3",
        snmpV3SecurityLevel: "authNoPriv",
        snmpV3Username: "core-traps",
        snmpV3AuthProtocol: "SHA256",
        snmpV3AuthKey: "core-auth-passphrase",
      });
      await addDevice({
        hostname: "10.30.0.2",
        snmpVersion: "V2c",
        snmpCommunityString: "public",
        snmpCredentialProfileId: PROFILE.toString(),
      });
    });

    afterEach(() => {
      SnmpTrapReceiverUsers.clearSharedUsers();
      jest.restoreAllMocks();
      sendJson.mockReset();
    });

    test("the first sync reads the probe's users and writes its report; the next, nothing changed, sends no statement", async () => {
      const first: Sync = await sync(PROBE);

      expect(first.statements.length).toBeGreaterThan(0);
      expect(
        first.statements.some((sql: string): boolean => {
          return sql.includes('UPDATE "Probe"');
        }),
      ).toBe(true);
      expect(authKeyOf(first.answer, "core-traps")).toBe(
        "core-auth-passphrase",
      );
      expect(authKeyOf(first.answer, "branch-traps")).toBe(
        "branch-auth-passphrase",
      );
      expect(await storedReport(PROBE)).toEqual(QUIET);

      for (let ask: number = 0; ask < 5; ask++) {
        const next: Sync = await sync(PROBE);

        expect(next.statements).toEqual([]);
        expect(next.answer).toEqual(first.answer);
      }

      expect(usersRead).toHaveBeenCalledTimes(1);
    });

    test("a device's credential rotated: the write's own hook reads the probe it is on, in one statement, and the next sync hands the new passphrase", async () => {
      await sync(PROBE);

      const [core]: Array<{ _id: string }> = await database.query(
        `SELECT "_id" FROM "NetworkDevice" WHERE "hostname" = '10.30.0.1'`,
      );
      const coreId: ObjectID = new ObjectID(core!._id);

      await database.query(
        `UPDATE "NetworkDevice" SET "snmpV3AuthKey" = 'rotated-core-passphrase' WHERE "_id" = $1`,
        [coreId.toString()],
      );

      statements = [];
      await (
        NetworkDeviceService as unknown as {
          onUpdateSuccess: UpdateHook<NetworkDevice>;
        }
      ).onUpdateSuccess(
        onUpdate({ snmpV3AuthKey: "rotated-core-passphrase" }),
        [coreId],
      );
      const hookStatements: Array<string> = statements;
      statements = null;

      expect(
        hookStatements.filter((sql: string): boolean => {
          return sql.includes('SELECT DISTINCT "probeId"::text AS "id"');
        }),
      ).toHaveLength(1);
      expect(tokens.get(`probe:${PROBE.toString()}`)).toBe(1);

      const after: Sync = await sync(PROBE);

      expect(after.statements.length).toBeGreaterThan(0);
      expect(authKeyOf(after.answer, "core-traps")).toBe(
        "rotated-core-passphrase",
      );

      // Written again against the new users, and then not again.
      expect((await sync(PROBE)).statements).toEqual([]);
      expect(usersRead).toHaveBeenCalledTimes(2);
    });

    test("a device moved to another probe: the probe it left stops handing its user, the one it is on hands it", async () => {
      await sync(PROBE);
      await sync(OTHER_PROBE);

      const [core]: Array<{ _id: string }> = await database.query(
        `SELECT "_id" FROM "NetworkDevice" WHERE "hostname" = '10.30.0.1'`,
      );
      const coreId: ObjectID = new ObjectID(core!._id);
      const before: NetworkDevice = new NetworkDevice(coreId);
      before.probeId = PROBE;

      await database.query(
        `UPDATE "NetworkDevice" SET "probeId" = $1 WHERE "_id" = $2`,
        [OTHER_PROBE.toString(), coreId.toString()],
      );
      await (
        NetworkDeviceService as unknown as {
          onUpdateSuccess: UpdateHook<NetworkDevice>;
        }
      ).onUpdateSuccess(
        onUpdate({ probeId: OTHER_PROBE }, { previousDevices: [before] }),
        [coreId],
      );

      const left: Sync = await sync(PROBE);
      const joined: Sync = await sync(OTHER_PROBE);

      expect(authKeyOf(left.answer, "core-traps")).toBeUndefined();
      expect(authKeyOf(joined.answer, "core-traps")).toBe(
        "core-auth-passphrase",
      );
    });

    test("a poll's own writes start no generation: the next sync still sends no statement", async () => {
      await sync(PROBE);

      const [core]: Array<{ _id: string }> = await database.query(
        `SELECT "_id" FROM "NetworkDevice" WHERE "hostname" = '10.30.0.1'`,
      );

      await (
        NetworkDeviceService as unknown as {
          onUpdateSuccess: UpdateHook<NetworkDevice>;
        }
      ).onUpdateSuccess(
        onUpdate({
          sysName: "branch-core-1",
          sysDescr: "Cisco IOS XE",
          lastPolledAt: new Date(),
          snmpEngineId: "80000009030000C0FFEE0001",
        }),
        [new ObjectID(core!._id)],
      );

      expect(tokens.get(`probe:${PROBE.toString()}`)).toBeUndefined();
      expect(tokens.get("every-probe")).toBeUndefined();
      expect((await sync(PROBE)).statements).toEqual([]);
    });

    test("the site's default profile rotated: every probe's users are read again, and the new passphrase handed over", async () => {
      await sync(PROBE);

      await database.query(
        `UPDATE "NetworkSnmpCredentialProfile" SET "snmpV3AuthKey" = 'rotated-branch-passphrase' WHERE "_id" = $1`,
        [PROFILE.toString()],
      );
      await (
        NetworkSnmpCredentialProfileService as unknown as {
          onUpdateSuccess: UpdateHook<NetworkSnmpCredentialProfile>;
        }
      ).onUpdateSuccess(
        onUpdate({ snmpV3AuthKey: "rotated-branch-passphrase" }),
        [PROFILE],
      );

      expect(tokens.get("every-probe")).toBe(1);

      const after: Sync = await sync(PROBE);

      expect(after.statements.length).toBeGreaterThan(0);
      expect(authKeyOf(after.answer, "branch-traps")).toBe(
        "rotated-branch-passphrase",
      );
    });

    test("a trap refused: the report that says so is written - its users not read again - and the same report after it is not", async () => {
      await sync(PROBE);

      const refused: SnmpTrapReceiverReport = {
        ...QUIET,
        refusals: [
          {
            sourceAddress: "10.30.0.2",
            reason: SnmpTrapRefusalReason.WrongDigest,
            userName: "branch-traps",
            count: 4,
            firstSeenAt: "2026-12-03T09:00:00.000Z",
            lastSeenAt: "2026-12-03T09:05:00.000Z",
          },
        ],
      };

      const written: Sync = await sync(PROBE, refused);

      expect(
        written.statements.filter((sql: string): boolean => {
          return sql.includes('UPDATE "Probe"');
        }),
      ).toHaveLength(1);
      expect(usersRead).toHaveBeenCalledTimes(1);

      const kept: SnmpTrapReceiverReport = (await storedReport(
        PROBE,
      )) as SnmpTrapReceiverReport;
      expect(kept.refusals).toHaveLength(1);
      // Named by the device it came from, found by its address.
      expect(kept.refusals[0]!.deviceIds).toHaveLength(1);

      expect((await sync(PROBE, refused)).statements).toEqual([]);
    });

    test("Valkey gone: every sync writes its report again, as before, with nothing left behind in it", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(false);

      const first: Sync = await sync(PROBE);
      const second: Sync = await sync(PROBE);

      for (const run of [first, second]) {
        expect(
          run.statements.some((sql: string): boolean => {
            return sql.includes('UPDATE "Probe"');
          }),
        ).toBe(true);
      }

      expect(valkey.values.size).toBe(0);
    });
  },
);
