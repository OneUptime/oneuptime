/*
 * Must stay the first import: the Dashboard's client builds its API URL from
 * HOST when UI/Config loads, and the Postgres Schema Drift job has no
 * config.env.
 */
import "../../UI/Utils/API/DashboardHost";
import MonitorListTelemetryApi from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorListTelemetryApi";
import useMonitorListTelemetry, {
  UseMonitorListTelemetryResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/useMonitorListTelemetry";
import BaseAPI from "../../../Server/API/BaseAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import DatabaseService from "../../../Server/Services/DatabaseService";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import ProjectService from "../../../Server/Services/ProjectService";
import UserService from "../../../Server/Services/UserService";
import {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../../../Server/Utils/Express";
import JSONWebToken from "../../../Server/Utils/JsonWebToken";
import MonitorLatestArrivals from "../../../Server/Utils/Monitor/MonitorLatestArrivals";
import MonitorListTelemetryQuery from "../../../Server/Utils/Monitor/MonitorListTelemetryQuery";
import { getLastCheckTimesOfLogSql } from "../../../Server/Utils/Monitor/MonitorProbeLastCheckTimes";
import MonitorProbeLastResults from "../../../Server/Utils/Monitor/MonitorProbeLastResults";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Entities from "../../../Models/DatabaseModels/Index";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import Includes from "../../../Types/BaseDatabase/Includes";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import { MonitorRowTelemetry } from "../../../Types/Monitor/MonitorListTelemetry";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI, { ListResult } from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import MonitorListTelemetryUtil from "../../../Utils/Monitor/MonitorListTelemetryUtil";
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
import { act, renderHook, waitFor } from "@testing-library/react";
import express from "express";
import { DataSource, EntityManager } from "typeorm";

/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME", OVER HTTP, AGAINST
 * A MIGRATED POSTGRES (#12427).
 *
 * A page of 50 monitors - Website and API monitors whose probes keep a
 * 100 KB response body for each step, Ping monitors, Synthetic monitors
 * with a 100 KB screenshot, probes switched off, checks at the same moment,
 * a check with no time of its own, a typed date, a monitor with no probes -
 * read two ways, each through the Dashboard's own client (ModelAPI, axios)
 * over HTTP (DashboardRequestsOverHttp) to the real user middleware, which
 * reads the reader's team and permission rows from the tables below, the
 * real routes, the permission layer, TypeORM and Postgres:
 *
 *   - as the list read it until #12427: its probe rows, every step's last
 *     check whole (the Synthetic monitors' rows without it), through
 *     POST /monitor-probe/get-list, each monitor's two values worked out
 *     in the browser;
 *   - as the list reads it now: the list's own hook
 *     (useMonitorListTelemetry), which sends the page's ids to
 *     POST /monitor/list-telemetry.
 *
 * Every monitor shows the same two values both ways, for a member who reads
 * every monitor and for one whose team reads only the monitors labelled
 * Production; a monitor of another project shows nothing either way. The
 * answer is under 10 KB where the rows came to megabytes.
 *
 * The rows are written as they were before #12493: a log, and no check
 * times beside it, so the route reads each step's two fields from the log.
 * Then each probe's next result is stored by the statement a probe's result
 * is stored with (MonitorProbeLastResults), which keeps them beside the log
 * (lastCheckTimes): every monitor shows the same values again, read without
 * decompressing a single log.
 *
 * Opt in with RUN_POSTGRES_MONITOR_LIST_TELEMETRY_TESTS=true against a
 * database the registered migrations have been applied to, e.g. from
 * packages/Common:
 *
 *   RUN_POSTGRES_MONITOR_LIST_TELEMETRY_TESTS=true \
 *   MONITOR_LIST_TELEMETRY_TEST_DATABASE_HOST=127.0.0.1 \
 *   MONITOR_LIST_TELEMETRY_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/MonitorListTelemetryPostgres.test.ts --forceExit
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml. The tables it
 * writes are copied from public into a uniquely named schema that is
 * dropped afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MONITOR_LIST_TELEMETRY_TESTS"] === "true"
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
  "Monitor",
  "MonitorLabel",
  "MonitorProbe",
];

const BODY_BYTES: number = 100 * 1024;
const T0: number = Date.parse("2026-12-03T10:00:00.000Z");

function at(offsetSeconds: number): Date {
  return new Date(T0 + offsetSeconds * 1000);
}

// The suites' seeded generator: the same page on every run.
const random: SeededRandom = seededRandom(12427);

// Text that does not compress to nothing, as a real page does not.
function bodyText(bytes: number): string {
  const words: Array<string> = [];
  let length: number = 0;

  while (length < bytes) {
    const word: string = random(2147483647).toString(36);
    words.push(word);
    length += word.length + 1;
  }

  return words.join(" ").slice(0, bytes);
}

interface ProbeRowSeed {
  isEnabled: boolean;
  lastPingAt: Date | null;
  createdAt: Date;
  // Its id, where the order of rows created at the same moment matters.
  id?: ObjectID;
  log: JSONObject | null;
}

interface MonitorSeed {
  id: ObjectID;
  name: string;
  monitorType: MonitorType;
  keepResponseContent: boolean;
  isProduction: boolean;
  probes: Array<ProbeRowSeed>;
}

function websiteCheck(data: {
  stepId: string;
  monitoredAt?: unknown;
  responseTimeInMs?: number;
}): JSONObject {
  const check: JSONObject = {
    isOnline: true,
    responseCode: 200,
    monitorStepId: data.stepId,
    responseHeaders: {
      "content-type": "text/html; charset=utf-8",
      "set-cookie": "session=8f14e45fceea167a5a36dedd4bea2543; HttpOnly",
    },
    responseBody: `<html><body><p>${bodyText(BODY_BYTES)}</p></body></html>`,
  };

  if (data.monitoredAt !== undefined) {
    check["monitoredAt"] = data.monitoredAt as JSONObject;
  }

  if (data.responseTimeInMs !== undefined) {
    check["responseTimeInMs"] = data.responseTimeInMs;
  }

  return check;
}

function apiCheck(data: {
  stepId: string;
  monitoredAt: string;
  responseTimeInMs: number;
}): JSONObject {
  return {
    isOnline: true,
    responseCode: 200,
    monitorStepId: data.stepId,
    monitoredAt: data.monitoredAt,
    responseTimeInMs: data.responseTimeInMs,
    responseHeaders: { "content-type": "application/json" },
    responseBody: JSON.stringify({
      token: "ghp_0123456789abcdefghijklmnopqrstuvwxyz",
      items: bodyText(BODY_BYTES).split(" "),
    }),
  };
}

function syntheticCheck(data: {
  stepId: string;
  monitoredAt: string;
  responseTimeInMs: number;
}): JSONObject {
  return {
    isOnline: true,
    monitorStepId: data.stepId,
    monitoredAt: data.monitoredAt,
    responseTimeInMs: data.responseTimeInMs,
    syntheticMonitorResponse: [
      {
        logMessages: ["opened the page"],
        screenshots: {
          home: Buffer.from(bodyText(BODY_BYTES)).toString("base64"),
        },
        executionTimeInMS: data.responseTimeInMs,
      },
    ],
  };
}

// The page: 50 monitors of every kind the two columns are drawn from.
function buildPage(): Array<MonitorSeed> {
  const monitors: Array<MonitorSeed> = [];
  const monitor: (
    monitorType: MonitorType,
    probes: Array<ProbeRowSeed>,
    options?: { keepResponseContent?: boolean; isProduction?: boolean },
  ) => void = (
    monitorType: MonitorType,
    probes: Array<ProbeRowSeed>,
    options?: { keepResponseContent?: boolean; isProduction?: boolean },
  ): void => {
    monitors.push({
      id: ObjectID.generate(),
      name: `${monitorType} ${monitors.length + 1}`,
      monitorType,
      keepResponseContent: options?.keepResponseContent ?? true,
      isProduction: options?.isProduction ?? monitors.length % 4 === 0,
      probes,
    });
  };

  // 20 Website monitors: three probes each, one switched off on some.
  for (let i: number = 0; i < 20; i++) {
    const stepId: string = ObjectID.generate().toString();

    monitor(
      MonitorType.Website,
      [0, 1, 2].map((probe: number): ProbeRowSeed => {
        const checkedAt: number = i * 60 + probe * 7;

        return {
          isEnabled: !(i % 5 === 0 && probe === 2),
          lastPingAt: at(checkedAt),
          createdAt: at(-3600 + probe),
          log: {
            [stepId]: websiteCheck({
              stepId,
              monitoredAt: at(checkedAt).toISOString(),
              responseTimeInMs: 100 + i * 3 + probe + 0.25,
            }),
          },
        };
      }),
    );
  }

  // 15 API monitors: two steps each, some keeping no response content.
  for (let i: number = 0; i < 15; i++) {
    const steps: Array<string> = [
      ObjectID.generate().toString(),
      ObjectID.generate().toString(),
    ];

    monitor(
      MonitorType.API,
      [0, 1, 2].map((probe: number): ProbeRowSeed => {
        const log: JSONObject = {};

        steps.forEach((stepId: string, step: number) => {
          log[stepId] = apiCheck({
            stepId,
            monitoredAt: at(i * 30 + probe * 11 + step).toISOString(),
            responseTimeInMs: 50 + i + probe * 10 + step,
          });
        });

        return {
          isEnabled: true,
          lastPingAt: at(i * 30 + probe * 11),
          createdAt: at(-7200 + probe),
          log,
        };
      }),
      { keepResponseContent: i % 3 !== 0 },
    );
  }

  // 5 Ping monitors: small checks, two with no time of their own.
  for (let i: number = 0; i < 5; i++) {
    const stepId: string = ObjectID.generate().toString();

    monitor(
      MonitorType.Ping,
      [0, 1].map((probe: number): ProbeRowSeed => {
        const check: JSONObject = {
          isOnline: true,
          monitorStepId: stepId,
          responseTimeInMs: 5 + i + probe,
        };

        if (i >= 2) {
          check["monitoredAt"] = at(i * 10 + probe).toISOString();
        }

        return {
          isEnabled: true,
          lastPingAt: at(i * 10 + probe * 3),
          createdAt: at(-60 + probe),
          log: { [stepId]: check },
        };
      }),
    );
  }

  /*
   * 4 Synthetic monitors, whose checks are later than their probes' pings
   * and have response times: the list read their rows without the checks,
   * so neither shows.
   */
  for (let i: number = 0; i < 4; i++) {
    const stepId: string = ObjectID.generate().toString();

    monitor(
      MonitorType.SyntheticMonitor,
      [0, 1, 2].map((probe: number): ProbeRowSeed => {
        return {
          isEnabled: true,
          lastPingAt: at(i * 100 + probe),
          createdAt: at(-500 + probe),
          log: {
            [stepId]: syntheticCheck({
              stepId,
              monitoredAt: at(i * 100 + probe + 50).toISOString(),
              responseTimeInMs: 4000 + i,
            }),
          },
        };
      }),
    );
  }

  /*
   * 3 monitors whose probes checked at the same moment: the list took the
   * response time of the one it read last - rows newest first, then by id.
   */
  for (let i: number = 0; i < 3; i++) {
    const stepId: string = ObjectID.generate().toString();
    const same: string = at(900 + i).toISOString();
    const ids: Array<ObjectID> = [ObjectID.generate(), ObjectID.generate()];

    monitor(
      MonitorType.Website,
      [0, 1].map((probe: number): ProbeRowSeed => {
        return {
          id: ids[probe]!,
          isEnabled: true,
          lastPingAt: at(800),
          // The first two at the same moment, the third a moment apart.
          createdAt: i === 2 ? at(-100 + probe) : at(-100),
          log: {
            [stepId]: websiteCheck({
              stepId,
              monitoredAt: same,
              responseTimeInMs: 300 + probe,
            }),
          },
        };
      }),
    );
  }

  // 2 monitors with no probes yet.
  monitor(MonitorType.Website, []);
  monitor(MonitorType.Port, []);

  // 1 monitor whose probes are all switched off: they all count.
  {
    const stepId: string = ObjectID.generate().toString();

    monitor(MonitorType.Port, [
      {
        isEnabled: false,
        lastPingAt: at(70),
        createdAt: at(-10),
        log: {
          [stepId]: {
            monitoredAt: {
              _type: "DateTime",
              value: at(75).toISOString(),
            },
            responseTimeInMs: 9,
          },
          // A check that is not an object counts for nothing.
          "not-an-object": "a check that is text",
          empty: null,
        },
      },
    ]);
  }

  expect(monitors).toHaveLength(50);

  return monitors;
}

interface TelemetryRead {
  telemetry: Map<string, MonitorRowTelemetry>;
  // The answers' sizes as they went over the wire, uncompressed.
  bytes: number;
  requests: Array<SentRequest>;
}

describePostgres(
  "The monitor list's Last checked and Response time, read without the checks' responses (#12427)",
  () => {
    const schema: string = `monitor_list_telemetry_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;

    let database: DataSource;
    let server: DashboardRequestsOverHttp;

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const memberId: ObjectID = ObjectID.generate();
    const labelReaderId: ObjectID = ObjectID.generate();
    const productionLabelId: ObjectID = ObjectID.generate();

    // Who the requests are sent as.
    let readerId: ObjectID = memberId;

    // Built once the suite runs: some 17 MB of checks, not wanted when it is skipped.
    let page: Array<MonitorSeed> = [];
    const otherProjectMonitorId: ObjectID = ObjectID.generate();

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

    const insertMonitor: (data: {
      seed: MonitorSeed;
      inProject: ObjectID;
    }) => Promise<void> = async (data: {
      seed: MonitorSeed;
      inProject: ObjectID;
    }): Promise<void> => {
      await insert("Monitor", {
        _id: data.seed.id,
        version: 1,
        projectId: data.inProject,
        name: data.seed.name,
        slug: `monitor-${data.seed.id.toString()}`,
        monitorType: data.seed.monitorType,
        currentMonitorStatusId: ObjectID.generate(),
        keepResponseContent: data.seed.keepResponseContent,
      });

      if (data.seed.isProduction) {
        await insert("MonitorLabel", {
          monitorId: data.seed.id,
          labelId: productionLabelId,
        });
      }

      for (const probe of data.seed.probes) {
        await insert("MonitorProbe", {
          _id: probe.id || ObjectID.generate(),
          version: 1,
          projectId: data.inProject,
          monitorId: data.seed.id,
          probeId: ObjectID.generate(),
          isEnabled: probe.isEnabled,
          lastPingAt: probe.lastPingAt,
          createdAt: probe.createdAt,
          updatedAt: probe.createdAt,
          lastMonitoringLog: probe.log ? JSON.stringify(probe.log) : null,
        });
      }
    };

    // The page's monitors, as the list holds them.
    const listedMonitors: () => Array<Monitor> = (): Array<Monitor> => {
      return page.map((seed: MonitorSeed): Monitor => {
        return Object.assign(new Monitor(), {
          _id: seed.id.toString(),
          monitorType: seed.monitorType,
        });
      });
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
     * As the list read it until #12427 (useMonitorListTelemetry, as it
     * was): the probe rows of the page's monitors, with every step's last
     * check, and the Synthetic monitors' without; each monitor's values
     * worked out in the browser (the rules MonitorListTelemetryUtil
     * .getProbeTelemetry keeps, held to that code line for line in its own
     * suite).
     */
    const readAsTheListDid: (
      monitors: Array<Monitor>,
    ) => Promise<TelemetryRead> = async (
      monitors: Array<Monitor>,
    ): Promise<TelemetryRead> => {
      const since: number = server.requests.length;
      const full: Array<ObjectID> = [];
      const light: Array<ObjectID> = [];

      for (const monitor of monitors) {
        (monitor.monitorType === MonitorType.SyntheticMonitor
          ? light
          : full
        ).push(new ObjectID(monitor._id!.toString()));
      }

      const lists: Array<ListResult<MonitorProbe>> = await Promise.all([
        ModelAPI.getList<MonitorProbe>({
          modelType: MonitorProbe,
          query: { projectId: projectId, monitorId: new Includes(full) },
          select: {
            monitorId: true,
            isEnabled: true,
            lastPingAt: true,
            lastMonitoringLog: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        }),
        ModelAPI.getList<MonitorProbe>({
          modelType: MonitorProbe,
          query: { projectId: projectId, monitorId: new Includes(light) },
          select: { monitorId: true, isEnabled: true, lastPingAt: true },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {},
        }),
      ]);

      const rowsOfMonitor: Map<string, Array<MonitorProbe>> = new Map();

      for (const list of lists) {
        for (const row of list.data) {
          const monitorId: string = row.monitorId!.toString();
          rowsOfMonitor.set(monitorId, [
            ...(rowsOfMonitor.get(monitorId) || []),
            row,
          ]);
        }
      }

      const telemetry: Map<string, MonitorRowTelemetry> = new Map();

      for (const [monitorId, rows] of rowsOfMonitor) {
        telemetry.set(
          monitorId,
          MonitorListTelemetryUtil.getProbeTelemetry(rows),
        );
      }

      const sent: Array<SentRequest> = answersOf(
        "POST",
        "/monitor-probe/get-list",
        since,
      );
      expect(sent).toHaveLength(2);

      return { telemetry, bytes: bytesOf(sent), requests: sent };
    };

    // As the list reads it now: its own hook, as MonitorTable calls it.
    const readAsTheListDoes: (monitors: Array<Monitor>) => Promise<{
      hook: UseMonitorListTelemetryResult;
      read: TelemetryRead;
    }> = async (
      monitors: Array<Monitor>,
    ): Promise<{
      hook: UseMonitorListTelemetryResult;
      read: TelemetryRead;
    }> => {
      const since: number = server.requests.length;
      const rendered: { current: UseMonitorListTelemetryResult } = renderHook(
        () => {
          return useMonitorListTelemetry();
        },
      ).result;

      act(() => {
        rendered.current.onMonitorsFetched(monitors);
      });

      await waitFor(
        () => {
          for (const monitor of monitors) {
            expect(rendered.current.isTelemetryLoadingForMonitor(monitor)).toBe(
              false,
            );
          }
        },
        { timeout: 60000 },
      );

      const sent: Array<SentRequest> = answersOf(
        "POST",
        "/monitor/list-telemetry",
        since,
      );
      expect(sent).toHaveLength(1);

      const telemetry: Map<string, MonitorRowTelemetry> = new Map();

      for (const monitor of monitors) {
        telemetry.set(
          monitor._id!.toString(),
          rendered.current.getTelemetryForMonitor(monitor),
        );
      }

      return {
        hook: rendered.current,
        read: { telemetry, bytes: bytesOf(sent), requests: sent },
      };
    };

    // What each monitor's cells show, by monitor: dashes where nothing was read.
    const cellsOf: (
      monitors: Array<Monitor>,
      telemetry: Map<string, MonitorRowTelemetry>,
    ) => Dictionary<string> = (
      monitors: Array<Monitor>,
      telemetry: Map<string, MonitorRowTelemetry>,
    ): Dictionary<string> => {
      const cells: Dictionary<string> = {};

      for (const monitor of monitors) {
        const value: MonitorRowTelemetry | undefined = telemetry.get(
          monitor._id!.toString(),
        );

        cells[monitor._id!.toString()] = `${
          value?.lastCheckedAt ? value.lastCheckedAt.toISOString() : "-"
        } | ${
          value?.responseTimeInMs === null ||
          value?.responseTimeInMs === undefined
            ? "-"
            : String(value.responseTimeInMs)
        }`;
      }

      return cells;
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["MONITOR_LIST_TELEMETRY_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["MONITOR_LIST_TELEMETRY_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["MONITOR_LIST_TELEMETRY_TEST_DATABASE_NAME"] ||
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
      getJestSpyOn(MonitorLatestArrivals, "putOverRows").mockResolvedValue(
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

      // The Dashboard's side: the reader is in the project, and may read probes.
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
        [projectId, "Fleet"],
        [otherProjectId, "Another project"],
      ] as Array<[ObjectID, string]>) {
        await insert("Project", {
          _id: id,
          name: name,
          slug: id.toString(),
          version: 1,
        });
      }

      await insert("Label", {
        _id: productionLabelId,
        projectId: projectId,
        name: "Production",
        slug: productionLabelId.toString(),
        color: "#000000",
        version: 1,
      });

      // A member who reads every monitor, and one whose team reads Production's.
      for (const [userId, permission, labelIds] of [
        [memberId, Permission.ProjectMember, []],
        [labelReaderId, Permission.ProjectMember, [productionLabelId]],
      ] as Array<[ObjectID, Permission, Array<ObjectID>]>) {
        const teamId: ObjectID = ObjectID.generate();
        const teamPermissionId: ObjectID = ObjectID.generate();

        await insert("User", {
          _id: userId,
          name: "Synthetic Reader",
          email: `${userId.toString()}@example.com`,
          slug: userId.toString(),
          version: 1,
        });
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
          _id: teamPermissionId,
          projectId: projectId,
          teamId: teamId,
          permission: permission,
          isBlockPermission: false,
          scope:
            labelIds.length > 0 ? PermissionScope.Labels : PermissionScope.All,
          version: 1,
        });

        for (const labelId of labelIds) {
          await insert("TeamPermissionLabel", {
            teamPermissionId: teamPermissionId,
            labelId: labelId,
          });
        }
      }

      UserPermissionUtil.clearL1Cache();

      page = buildPage();

      for (const seed of page) {
        await insertMonitor({ seed, inProject: projectId });
      }

      // Another project's monitor, with a probe of its own.
      await insertMonitor({
        seed: {
          id: otherProjectMonitorId,
          name: "Another project's",
          monitorType: MonitorType.Website,
          keepResponseContent: true,
          isProduction: false,
          probes: [
            {
              isEnabled: true,
              lastPingAt: at(5),
              createdAt: at(0),
              log: {
                step: { monitoredAt: at(5).toISOString(), responseTimeInMs: 1 },
              },
            },
          ],
        },
        inProject: otherProjectId,
      });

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
        new MonitorAPI().getRouter(),
        new BaseAPI<MonitorProbe, DatabaseService<BaseModel>>(
          MonitorProbe,
          MonitorProbeService as unknown as DatabaseService<BaseModel>,
        ).getRouter(),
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

    test("a member's page of 50 monitors shows the same Last checked and Response time as when the list read the probes' rows, from under 10 KB where the rows came to megabytes", async () => {
      readerId = memberId;
      const monitors: Array<Monitor> = listedMonitors();

      const before: TelemetryRead = await readAsTheListDid(monitors);
      const now: { read: TelemetryRead } = await readAsTheListDoes(monitors);

      expect(cellsOf(monitors, now.read.telemetry)).toEqual(
        cellsOf(monitors, before.telemetry),
      );

      // The page had something to compare: values on most rows.
      const shown: Array<string> = Object.values(
        cellsOf(monitors, now.read.telemetry),
      );
      expect(
        shown.filter((cell: string): boolean => {
          return !cell.endsWith("| -");
        }).length,
      ).toBeGreaterThanOrEqual(40);

      // The sizes, in the log, to compare a run with the issue's numbers.
      process.stdout.write(
        `\n[monitor list telemetry] 50 monitors: probe rows ${before.bytes} bytes in ${before.requests.length} requests; answer ${now.read.bytes} bytes in ${now.read.requests.length} request\n`,
      );

      // The rows came to megabytes; the answer is under 10 KB.
      expect(before.bytes).toBeGreaterThan(5 * 1024 * 1024);
      expect(now.read.bytes).toBeLessThan(10 * 1024);

      // The answer holds the two values and nothing of the checks.
      const answer: string = JSON.stringify(now.read.requests[0]!.answer);
      expect(answer).not.toContain("responseBody");
      expect(answer).not.toContain("ghp_");
    });

    test("what the page shows where the list's rules matter: probes switched off, checks at the same moment, a check with no time of its own, a typed date, a Synthetic monitor, no probes", async () => {
      readerId = memberId;
      const monitors: Array<Monitor> = listedMonitors();
      const now: { read: TelemetryRead } = await readAsTheListDoes(monitors);
      const cells: Dictionary<string> = cellsOf(monitors, now.read.telemetry);
      const cellOf: (index: number) => string = (index: number): string => {
        return cells[page[index]!.id.toString()]!;
      };

      // Website 1: its third probe is off, so the second's check is the latest.
      expect(cellOf(0)).toBe(`${at(7).toISOString()} | 101.25`);
      // Website 2: all three probes count.
      expect(cellOf(1)).toBe(`${at(74).toISOString()} | 105.25`);
      // Ping 2: no time on its checks, so each counts at its probe's ping.
      expect(cellOf(36)).toBe(`${at(13).toISOString()} | 7`);
      // Ping 3: its last ping is later than its last check, which has the time.
      expect(cellOf(37)).toBe(`${at(23).toISOString()} | 8`);
      // Synthetic 1: its probes' pings, and no response time.
      expect(cellOf(40)).toBe(`${at(2).toISOString()} | -`);

      // Same moment, rows created together: the one with the larger id is read last.
      for (const index of [44, 45]) {
        const seed: MonitorSeed = page[index]!;
        const readLast: number =
          seed.probes[0]!.id!.toString() < seed.probes[1]!.id!.toString()
            ? 1
            : 0;
        expect(cellOf(index)).toBe(
          `${at(900 + index - 44).toISOString()} | ${300 + readLast}`,
        );
      }

      // Same moment, rows created apart: the older row is read last.
      expect(cellOf(46)).toBe(`${at(902).toISOString()} | 300`);

      // No probes: dashes.
      expect(cellOf(47)).toBe("- | -");
      expect(cellOf(48)).toBe("- | -");

      // All probes off, so they all count; the typed date is its date.
      expect(cellOf(49)).toBe(`${at(75).toISOString()} | 9`);
    });

    test("a reader whose team reads only Production's monitors gets those monitors' values, as the list's read gave them, and nothing of the others - however many it asks about", async () => {
      readerId = labelReaderId;
      const monitors: Array<Monitor> = listedMonitors();

      const before: TelemetryRead = await readAsTheListDid(monitors);
      const answer: Map<string, MonitorRowTelemetry> =
        await MonitorListTelemetryApi.fetchTelemetry(
          monitors.map((monitor: Monitor): string => {
            return monitor._id!.toString();
          }),
        );

      expect(cellsOf(monitors, answer)).toEqual(
        cellsOf(monitors, before.telemetry),
      );

      const production: Array<string> = page
        .filter((seed: MonitorSeed): boolean => {
          return seed.isProduction && seed.probes.length > 0;
        })
        .map((seed: MonitorSeed): string => {
          return seed.id.toString();
        });

      expect(production.length).toBeGreaterThan(5);
      expect(Array.from(answer.keys()).sort()).toEqual([...production].sort());
    });

    test("another project's monitor, asked about by its id: nothing", async () => {
      readerId = memberId;

      const answer: Map<string, MonitorRowTelemetry> =
        await MonitorListTelemetryApi.fetchTelemetry([
          otherProjectMonitorId.toString(),
          page[0]!.id.toString(),
        ]);

      expect(Array.from(answer.keys())).toEqual([page[0]!.id.toString()]);
    });

    // Postgres' buffers the route's read of the rows' checks goes through: the logs' too, when it reads them.
    const buffersOfTheRead: (rowIds: Array<string>) => Promise<number> = async (
      rowIds: Array<string>,
    ): Promise<number> => {
      const plans: Array<{ "QUERY PLAN": Array<{ Plan: JSONObject }> }> =
        await database.query(
          `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ${MonitorListTelemetryQuery.getLastChecksSql()}`,
          [rowIds, projectId.toString(), MonitorType.SyntheticMonitor],
        );
      const plan: JSONObject = plans[0]!["QUERY PLAN"][0]!.Plan;

      return (
        Number(plan["Shared Hit Blocks"] || 0) +
        Number(plan["Shared Read Blocks"] || 0)
      );
    };

    /*
     * The blocks of the logs' out-of-line storage (MonitorProbe's TOAST
     * table) the same read fetches: what reading a row's log costs.
     */
    const logBlocksOfTheRead: (
      rowIds: Array<string>,
    ) => Promise<number> = async (rowIds: Array<string>): Promise<number> => {
      return await database.transaction(
        async (manager: EntityManager): Promise<number> => {
          const fetched: () => Promise<number> = async (): Promise<number> => {
            const rows: Array<{ blocks: number }> = await manager.query(
              `SELECT pg_stat_get_xact_blocks_fetched(c."reltoastrelid")::int AS "blocks"
                     FROM pg_class c
                    WHERE c."oid" = to_regclass($1)`,
              [`"${schema}"."MonitorProbe"`],
            );

            return Number(rows[0]!.blocks);
          };

          const before: number = await fetched();

          await manager.query(MonitorListTelemetryQuery.getLastChecksSql(), [
            rowIds,
            projectId.toString(),
            MonitorType.SyntheticMonitor,
          ]);

          return (await fetched()) - before;
        },
      );
    };

    test("once each probe's next result has stored its check times beside its log (#12493), every monitor shows the same values, read without decompressing a single log", async () => {
      readerId = memberId;
      const monitors: Array<Monitor> = listedMonitors();
      const before: TelemetryRead = await readAsTheListDid(monitors);

      const rows: Array<{
        _id: string;
        monitorId: string;
        probeId: string;
        lastMonitoringLog: JSONObject | null;
      }> = await database.query(
        `SELECT "_id", "monitorId", "probeId", "lastMonitoringLog"
           FROM "MonitorProbe"
          WHERE "projectId" = $1`,
        [projectId.toString()],
      );
      const rowIds: Array<string> = rows.map((row: { _id: string }): string => {
        return row._id;
      });

      // Written as before #12493: no row has its check times yet.
      const fromLogs: number = await buffersOfTheRead(rowIds);
      const logBlocksBefore: number = await logBlocksOfTheRead(rowIds);

      // Each row's next result: its first step's check, stored again as a probe stores one.
      for (const row of rows) {
        const log: JSONObject = row.lastMonitoringLog!;
        const stepId: string = Object.keys(log).find((key: string): boolean => {
          const value: unknown = log[key];

          return (
            Boolean(value) && typeof value === "object" && !Array.isArray(value)
          );
        })!;

        await MonitorProbeLastResults.persistResult({
          monitorId: new ObjectID(row.monitorId),
          reportingProbeId: new ObjectID(row.probeId),
          reportedStepId: stepId,
          result: log[stepId] as JSONObject,
        });
      }

      // Every row has its check times now, and they are what the list read from its log.
      const kept: Array<{ missing: number; different: number }> =
        await database.query(
          `SELECT count(*) FILTER (WHERE "lastCheckTimes" IS NULL)::int AS "missing",
                  count(*) FILTER (
                    WHERE "lastCheckTimes" IS DISTINCT FROM ${getLastCheckTimesOfLogSql('"lastMonitoringLog"')}
                  )::int AS "different"
             FROM "MonitorProbe"
            WHERE "projectId" = $1`,
          [projectId.toString()],
        );
      expect(kept[0]).toEqual({ missing: 0, different: 0 });

      const now: { read: TelemetryRead } = await readAsTheListDoes(monitors);

      expect(cellsOf(monitors, now.read.telemetry)).toEqual(
        cellsOf(monitors, before.telemetry),
      );

      const fromCheckTimes: number = await buffersOfTheRead(rowIds);
      const logBlocksAfter: number = await logBlocksOfTheRead(rowIds);

      // The numbers, in the log, to compare a run with the issue's.
      process.stdout.write(
        `\n[monitor list telemetry] the page's ${rowIds.length} probe rows: ${fromLogs} buffers read with their logs (${logBlocksBefore} of the logs' out-of-line storage), ${fromCheckTimes} with their check times (${logBlocksAfter})\n`,
      );

      // The logs were read, out of line, before; not a block of them now.
      expect(logBlocksBefore).toBeGreaterThan(rowIds.length);
      expect(logBlocksAfter).toBe(0);
      expect(fromCheckTimes).toBeLessThan(fromLogs);
    });

    test("a row with its check times is read without its log: a log rewritten behind their back changes nothing the page shows, until they are gone", async () => {
      readerId = memberId;
      const monitors: Array<Monitor> = listedMonitors();
      const before: { read: TelemetryRead } = await readAsTheListDoes(monitors);

      // Every log rewritten with a later check, the check times left as they were.
      await database.query(
        `UPDATE "MonitorProbe"
            SET "lastMonitoringLog" = jsonb_build_object(
                  'rewritten',
                  jsonb_build_object(
                    'monitoredAt', '2030-01-01T00:00:00.000Z',
                    'responseTimeInMs', 1
                  )
                )
          WHERE "projectId" = $1`,
        [projectId.toString()],
      );

      const after: { read: TelemetryRead } = await readAsTheListDoes(monitors);

      expect(cellsOf(monitors, after.read.telemetry)).toEqual(
        cellsOf(monitors, before.read.telemetry),
      );

      // Without them, as before #12493, the same route reads the rewritten logs.
      await database.query(
        `UPDATE "MonitorProbe" SET "lastCheckTimes" = NULL WHERE "projectId" = $1`,
        [projectId.toString()],
      );

      const fromLogs: { read: TelemetryRead } =
        await readAsTheListDoes(monitors);

      expect(
        cellsOf(monitors, fromLogs.read.telemetry)[page[0]!.id.toString()],
      ).toBe("2030-01-01T00:00:00.000Z | 1");
    });
  },
);
