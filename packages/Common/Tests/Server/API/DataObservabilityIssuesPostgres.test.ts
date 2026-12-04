import { mockRouter } from "./Helpers";
import PostgresListRouteHarness from "./PostgresListRouteHarness";
import DashboardHomeOverviewAPI from "../../../Server/API/DashboardHomeOverviewAPI";
import DataObservabilityAPI, {
  SCHEMA_CHANGE_EVENTS,
} from "../../../Server/API/DataObservabilityAPI";
import DataAssetFeedService from "../../../Server/Services/DataAssetFeedService";
import DataAssetService from "../../../Server/Services/DataAssetService";
import DataCheckService from "../../../Server/Services/DataCheckService";
import QueryHelper from "../../../Server/Types/Database/QueryHelper";
import Query from "../../../Server/Types/Database/Query";
import DataObservabilityAttentionCount from "../../../Server/Utils/DataObservability/DataObservabilityAttentionCount";
import DataObservabilityAttentionReader, {
  DataObservabilityAttention,
} from "../../../Server/Utils/DataObservability/DataObservabilityAttentionReader";
import DataObservabilityIssues from "../../../Server/Utils/DataObservability/DataObservabilityIssues";
import DataObservabilityReadScope, {
  DataObservabilityScope,
  withConditions,
} from "../../../Server/Utils/DataObservability/DataObservabilityReadScope";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataCheck from "../../../Models/DatabaseModels/DataCheck";
import DataAssetFeed, {
  DataAssetFeedEventType,
} from "../../../Models/DatabaseModels/DataAssetFeed";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewSignal,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import DataAssetKind from "../../../Types/DataObservability/DataAssetKind";
import {
  DataAssetFreshness,
  DataAssetFreshnessResult,
  getDataAssetFreshness,
  getDataAssetLateAt,
} from "../../../Types/DataObservability/DataAssetFreshness";
import { isDataAssetUnused } from "../../../Types/DataObservability/DataAssetReads";
import {
  DATA_OBSERVABILITY_API_ROUTES,
  DataObservabilityIssueAlertFilter,
  DataObservabilityIssuesRequest,
  DataObservabilityIssuesResponse,
  DataObservabilityOverview,
  DataObservabilityOverviewAsset,
  DataObservabilityOverviewChange,
  DataObservabilityStoreSummary,
  MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
  SCHEMA_CHANGE_WINDOW_IN_DAYS,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import {
  DataAttentionItem,
  DataAttentionKind,
  DataCheckHealth,
  DataCheckHealthAnswer,
  sortDataAttentionItems,
} from "../../../Types/DataObservability/DataObservabilityAttention";
import { DataCheckType } from "../../../Types/DataObservability/DataCheckType";
import { getDataPipelineLateAt } from "../../../Types/DataObservability/DataPipelineSchedule";
import { DataProductStatus } from "../../../Types/DataObservability/DataProductFreshness";
import {
  DataReconciliationMeasure,
  DataReconciliationStatus,
  DataReconciliationToleranceType,
} from "../../../Types/DataObservability/DataReconciliation";
import { DataCircuitBreakerReasonKind } from "../../../Types/DataObservability/DataCircuitBreaker";
import { DataStoreKind } from "../../../Types/DataSecurity/DataStoreKind";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * DATA OBSERVABILITY'S ISSUES FOR A LARGE PROJECT, THROUGH THE REAL SERVER
 * ON MIGRATED POSTGRES (#12739).
 *
 * The Issues page, and Home's Needs attention, read what needs someone in
 * Data Observability: a database that could not be read, a failed or late
 * pipeline, a failing check, a late table... Every read worked the late
 * tables out from scratch: it read every table its reader may read - up to
 * 50,000 rows - and kept the ones past their usual rhythm in memory. For a
 * project of 20,000 tables that took half a second, on every Home load and
 * every Issues page.
 *
 * Each table keeps when it goes late (DataAsset.lateAt, written with its
 * last change and its usual interval: getDataAssetLateAt), so the late
 * tables are asked for by an index instead, and each database's late count
 * is counted, not read row by row.
 *
 * Here one project holds 20,000 tables in eleven databases - 2,000 of them
 * late, others fresh, dropped, views, or of a rhythm not known yet, and a
 * table a moment either side of late - with 1,000 checks, pipelines, data
 * products, reconciliations, alerts and owners. For four readers - a
 * project member, a telemetry viewer (who may read owners), a role limited
 * to a label, and one limited to what its members own - the route's answer
 * is set against today's computation, written out here as the route worked
 * it out before: every readable table read, the late ones worked out in
 * memory. The same items, in the same order, with the same counts, owners
 * and databases; and the route reads none of the tables that are not late.
 * Home reads them in its one request now: its signal is set against the
 * Issues route, for every reader. The Overview counts its figures - the
 * tables, the dropped and the unused ones - instead of reading every table
 * (#12987): they, and its schema changes, are set against today's
 * computation for every reader too. The times - the routes', today's, and
 * Home's request with them and without - are printed.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to (see PostgresListRouteHarness):
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/DataObservabilityIssuesPostgres.test.ts --forceExit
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

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// The moment every read is made at: half a second past the minute.
const NOW: Date = new Date("2026-12-04T12:00:00.500Z");
const NOW_MS: number = NOW.getTime();
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;

const TABLE_COUNT: number = 20_000;
const CHECK_COUNT: number = 1_000;
const PIPELINE_COUNT: number = 50;
// How many times each read is timed: its median and slowest-but-one are printed.
const TIMED_READS: number = 15;

// Ten databases read as usual, and one whose last collection failed.
const STORE_COUNT: number = 10;
const FAILED_STORE: number = STORE_COUNT;

// Every tenth table is late; a few of a kind each table is not.
const isLateTable: (index: number) => boolean = (index: number): boolean => {
  return index % 10 === 0;
};
const isView: (index: number) => boolean = (index: number): boolean => {
  return index % 50 === 7;
};
const isDroppedTable: (index: number) => boolean = (index: number): boolean => {
  return index % 50 === 13;
};
const hasNoRhythm: (index: number) => boolean = (index: number): boolean => {
  return index % 40 === 3;
};
const storeOfTable: (index: number) => number = (index: number): number => {
  return index % 1000 === 999 ? FAILED_STORE : index % STORE_COUNT;
};

// Of the tables a moment either side of late: lateAt half a second ago is not late yet.
const ALMOST_LATE_TABLE: number = 20_001;
const JUST_LATE_TABLE: number = 20_002;

interface SeededTable {
  id: ObjectID;
  index: number;
  storeIndex: number;
  assetKey: string;
}

interface Reader {
  name: string;
  userId: ObjectID;
}

interface Timing {
  median: number;
  slowest: number;
}

const median: (values: Array<number>) => Timing = (
  values: Array<number>,
): Timing => {
  const sorted: Array<number> = [...values].sort((a: number, b: number) => {
    return a - b;
  });

  return {
    median: sorted[Math.floor(sorted.length / 2)]!,
    // The slowest but one: one stall of the machine is not the read's.
    slowest: sorted[Math.max(0, sorted.length - 2)]!,
  };
};

describePostgres(
  "Data Observability's issues for a large project, through the real server on Postgres (#12739)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "data_issues",
      tables: [
        "DataStore",
        "DataStoreLabel",
        "DataAsset",
        "DataAssetLabel",
        "DataAssetOwnerUser",
        "DataAssetOwnerTeam",
        "DataAssetFeed",
        "DataCheck",
        "DataPipeline",
        "DataPipelineOwnerUser",
        "DataPipelineOwnerTeam",
        "DataProduct",
        "DataReconciliation",
        "DataAlert",
        "Alert",
        "AlertState",
        "AlertSeverity",
        "Monitor",
      ],
    });

    // The routes, as the app registers them; Home's as its module is read.
    new DataObservabilityAPI();
    expect(DashboardHomeOverviewAPI).toBeDefined();

    const project: ObjectID = ObjectID.generate();
    const finance: ObjectID = ObjectID.generate();
    const ownersTeam: ObjectID = ObjectID.generate();

    // A project member: reads the whole project, and not who owns a table.
    const member: Reader = {
      name: "a project member",
      userId: ObjectID.generate(),
    };
    // A telemetry viewer: the whole project, owners too.
    const viewer: Reader = {
      name: "a telemetry viewer",
      userId: ObjectID.generate(),
    };
    // Reads tables only of the databases labelled Finance.
    const labelled: Reader = {
      name: "a role limited to a label",
      userId: ObjectID.generate(),
    };
    // Reads only the tables and pipelines they own.
    const ownedOnly: Reader = {
      name: "a role limited to what they own",
      userId: ObjectID.generate(),
    };
    const READERS: Array<Reader> = [member, viewer, labelled, ownedOnly];

    const storeIds: Array<ObjectID> = [];
    const tables: Array<SeededTable> = [];
    const tableByIndex: Map<number, SeededTable> = new Map();

    // Many rows of one table in a few statements, as their columns are given.
    const insertMany: (
      table: string,
      rows: Array<Dictionary<unknown>>,
    ) => Promise<void> = async (
      table: string,
      rows: Array<Dictionary<unknown>>,
    ): Promise<void> => {
      if (rows.length === 0) {
        return;
      }

      const columns: Array<string> = Object.keys(rows[0]!);

      for (let start: number = 0; start < rows.length; start += 500) {
        const params: Array<unknown> = [];
        const values: Array<string> = rows
          .slice(start, start + 500)
          .map((row: Dictionary<unknown>): string => {
            return `(${columns
              .map((column: string): string => {
                const value: unknown = row[column];

                params.push(
                  value instanceof ObjectID
                    ? value.toString()
                    : value !== null &&
                        typeof value === "object" &&
                        !(value instanceof Date)
                      ? JSON.stringify(value)
                      : value,
                );

                return `$${params.length}`;
              })
              .join(", ")})`;
          });

        await harness.query(
          `INSERT INTO "${harness.schema}"."${table}" (${columns
            .map((column: string): string => {
              return `"${column}"`;
            })
            .join(", ")}) VALUES ${values.join(", ")}`,
          params,
        );
      }
    };

    // A table's row, its lateAt written as the collection writes it.
    const tableRow: (data: {
      table: SeededTable;
      kind: DataAssetKind;
      lastChangedAt: Date | null;
      updateIntervalInSeconds: number | null;
      isDropped: boolean;
    }) => Dictionary<unknown> = (data: {
      table: SeededTable;
      kind: DataAssetKind;
      lastChangedAt: Date | null;
      updateIntervalInSeconds: number | null;
      isDropped: boolean;
    }): Dictionary<unknown> => {
      return {
        _id: data.table.id,
        projectId: project,
        dataStoreId: storeIds[data.table.storeIndex]!,
        dataStoreName: `warehouse-${String(data.table.storeIndex).padStart(2, "0")}`,
        dataStoreKind: DataStoreKind.PostgreSql,
        assetKey: data.table.assetKey,
        schemaName: data.table.assetKey.split(".")[0]!,
        name: data.table.assetKey.split(".")[1]!,
        assetKind: data.kind,
        // A table's columns, as the collection keeps them: what makes a row as wide as a real one.
        columns: Array.from(
          { length: 8 },
          (_value: unknown, column: number) => {
            return {
              name: `column_${column}`,
              type: column % 2 === 0 ? "bigint" : "character varying",
              isNullable: column % 3 === 0,
            };
          },
        ),
        columnCount: 8,
        rowCount: 1000 + data.table.index,
        sizeInBytes: 8192 * (1 + (data.table.index % 100)),
        lastChangedAt: data.lastChangedAt,
        updateIntervalInSeconds: data.updateIntervalInSeconds,
        lateAt: getDataAssetLateAt({
          kind: data.kind,
          lastChangedAt: data.lastChangedAt,
          updateIntervalInSeconds: data.updateIntervalInSeconds,
        }),
        lastCollectedAt: new Date(NOW_MS - 5 * MINUTE),
        /*
         * Unread for ninety days to the millisecond - unused - and a moment
         * short of it, not yet (isDataAssetUnused).
         */
        unreadSince:
          data.table.index % 6 === 0
            ? new Date(NOW_MS - 90 * 24 * HOUR)
            : data.table.index % 6 === 3
              ? new Date(NOW_MS - 90 * 24 * HOUR + 1)
              : null,
        isDropped: data.isDropped,
        droppedAt: data.isDropped ? new Date(NOW_MS - 24 * HOUR) : null,
        version: 1,
      };
    };

    const seedTable: (index: number) => SeededTable = (
      index: number,
    ): SeededTable => {
      const table: SeededTable = {
        id: ObjectID.generate(),
        index,
        storeIndex: storeOfTable(index),
        assetKey: `schema_${index % 50}.table_${String(index).padStart(5, "0")}`,
      };

      tables.push(table);
      tableByIndex.set(index, table);
      return table;
    };

    const seedTables: () => Promise<void> = async (): Promise<void> => {
      const rows: Array<Dictionary<unknown>> = [];

      for (let index: number = 0; index < TABLE_COUNT; index++) {
        const table: SeededTable = seedTable(index);
        const interval: number | null = hasNoRhythm(index)
          ? null
          : [15 * 60, 60 * 60, 24 * 60 * 60][index % 3]!;
        const allowedMs: number = interval
          ? Math.max(interval * 2, interval + 15 * 60) * SECOND
          : 0;
        /*
         * Late by a few seconds to a few days, with many tables late by the
         * very same whole second - ordered by when they last changed, then
         * by name - and some a fraction of a second apart within it.
         */
        const overdueMs: number =
          ((index / 10) % 700) * 7 * MINUTE + ((index / 10) % 3) * 300 + SECOND;
        // Not late: a quarter of its interval since its last change.
        const lastChangedAt: Date = isLateTable(index)
          ? new Date(NOW_MS - allowedMs - overdueMs)
          : interval
            ? new Date(NOW_MS - (interval * SECOND) / 4)
            : // No rhythm known, and changed long ago: never called late.
              new Date(NOW_MS - 30 * 24 * HOUR);

        rows.push(
          tableRow({
            table,
            // A view's freshness is its sources': never late, however long since it changed.
            kind: isView(index) ? DataAssetKind.View : DataAssetKind.Table,
            lastChangedAt:
              isView(index) || isDroppedTable(index)
                ? new Date(NOW_MS - 30 * 24 * HOUR)
                : lastChangedAt,
            updateIntervalInSeconds: interval,
            // Gone from its database a day ago, long past its rhythm: never late.
            isDropped: isDroppedTable(index),
          }),
        );
      }

      // A moment either side of late: lateAt half a second ago, and a whole second ago.
      for (const [index, lateAgoMs] of [
        [ALMOST_LATE_TABLE, 500],
        [JUST_LATE_TABLE, 1000],
      ] as Array<[number, number]>) {
        const table: SeededTable = seedTable(index);

        rows.push(
          tableRow({
            table,
            kind: DataAssetKind.Table,
            lastChangedAt: new Date(NOW_MS - lateAgoMs - 2 * HOUR),
            updateIntervalInSeconds: 60 * 60,
            isDropped: false,
          }),
        );
      }

      await insertMany("DataAsset", rows);
    };

    const seedStores: () => Promise<void> = async (): Promise<void> => {
      const rows: Array<Dictionary<unknown>> = [];

      for (let index: number = 0; index <= FAILED_STORE; index++) {
        const id: ObjectID = ObjectID.generate();
        storeIds.push(id);

        rows.push({
          _id: id,
          projectId: project,
          name: `warehouse-${String(index).padStart(2, "0")}`,
          storeKey: `postgres://warehouse-${index}`,
          kind: DataStoreKind.PostgreSql,
          // Read through a probe: connected.
          scanProbeId: ObjectID.generate(),
          isTableHealthEnabled: true,
          tableHealthStatus: index === FAILED_STORE ? "Failed" : "Collected",
          tableHealthMessage:
            index === FAILED_STORE ? "password authentication failed" : null,
          tableHealthCollectedAt: new Date(NOW_MS - 5 * MINUTE),
          tableHealthAssetCount: 2000,
          version: 1,
        });
      }

      await insertMany("DataStore", rows);

      // Finance: the first three databases.
      await insertMany(
        "DataStoreLabel",
        [0, 1, 2].map((index: number): Dictionary<unknown> => {
          return { dataStoreId: storeIds[index]!, labelId: finance };
        }),
      );
    };

    const seedLabelsAndOwners: () => Promise<void> =
      async (): Promise<void> => {
        const labelRows: Array<Dictionary<unknown>> = [];
        const userOwners: Array<Dictionary<unknown>> = [];
        const teamOwners: Array<Dictionary<unknown>> = [];

        for (const table of tables) {
          // A quarter of the tables carry the label themselves.
          if (table.index % 4 === 0) {
            labelRows.push({ dataAssetId: table.id, labelId: finance });
          }

          if (table.index % 9 === 0) {
            userOwners.push({
              _id: ObjectID.generate(),
              projectId: project,
              userId: ownedOnly.userId,
              dataAssetId: table.id,
              version: 1,
            });
          }

          if (table.index % 11 === 0) {
            teamOwners.push({
              _id: ObjectID.generate(),
              projectId: project,
              teamId: ownersTeam,
              dataAssetId: table.id,
              version: 1,
            });
          }
        }

        await insertMany("DataAssetLabel", labelRows);
        await insertMany("DataAssetOwnerUser", userOwners);
        await insertMany("DataAssetOwnerTeam", teamOwners);
      };

    const alertStates: Dictionary<ObjectID> = {};
    const severity: ObjectID = ObjectID.generate();
    let alertNumber: number = 0;

    const seedAlertStates: () => Promise<void> = async (): Promise<void> => {
      const rows: Array<Dictionary<unknown>> = [];

      for (const [name, order, flag] of [
        ["Identified", 1, "isCreatedState"],
        ["Acknowledged", 2, "isAcknowledgedState"],
        ["Resolved", 3, "isResolvedState"],
      ] as Array<[string, number, string]>) {
        const id: ObjectID = ObjectID.generate();
        alertStates[name] = id;

        rows.push({
          _id: id,
          projectId: project,
          name,
          color: "#000000",
          order,
          isCreatedState: flag === "isCreatedState",
          isAcknowledgedState: flag === "isAcknowledgedState",
          isResolvedState: flag === "isResolvedState",
          version: 1,
        });
      }

      await insertMany("AlertState", rows);
      await harness.insert("AlertSeverity", {
        _id: severity,
        projectId: project,
        name: "High",
        slug: severity.toString(),
        color: "#ff0000",
        order: 1,
        version: 1,
      });
    };

    // An alert, open or resolved, about a monitor if it has one.
    const alertRow: (data: {
      isOpen: boolean;
      monitorId?: ObjectID | undefined;
      createdAt: Date;
    }) => Dictionary<unknown> & { _id: ObjectID } = (data: {
      isOpen: boolean;
      monitorId?: ObjectID | undefined;
      createdAt: Date;
    }): Dictionary<unknown> & { _id: ObjectID } => {
      alertNumber++;

      return {
        _id: ObjectID.generate(),
        projectId: project,
        title: `Alert ${alertNumber}`,
        alertNumber,
        alertNumberWithPrefix: `ALT-${alertNumber}`,
        currentAlertStateId: data.isOpen
          ? alertStates["Identified"]!
          : alertStates["Resolved"]!,
        alertSeverityId: severity,
        monitorId: data.monitorId || null,
        createdAt: data.createdAt,
        version: 1,
      };
    };

    const seedChecks: () => Promise<void> = async (): Promise<void> => {
      const checks: Array<Dictionary<unknown>> = [];
      const alerts: Array<Dictionary<unknown>> = [];

      for (let index: number = 0; index < CHECK_COUNT; index++) {
        const table: SeededTable = tableByIndex.get(index * 20 + (index % 7))!;
        const isDbtTest: boolean = index % 50 === 49;
        const monitorId: ObjectID | null =
          index % 10 === 0 ? ObjectID.generate() : null;

        checks.push({
          _id: ObjectID.generate(),
          projectId: project,
          dataAssetId: table.id,
          dataStoreId: storeIds[table.storeIndex]!,
          name: `check_${String(index).padStart(4, "0")}`,
          checkType: isDbtTest ? DataCheckType.DbtTest : DataCheckType.RowCount,
          isEnabled: index % 100 !== 99,
          lastRunAt:
            index % 13 === 12 ? null : new Date(NOW_MS - (index % 60) * MINUTE),
          lastRunStatus: isDbtTest
            ? index % 100 === 49
              ? "Failed"
              : "Pass"
            : index % 25 === 1
              ? "Failed"
              : "Ran",
          lastRunMessage: index % 25 === 1 ? "relation does not exist" : null,
          monitorId,
          version: 1,
        });

        if (monitorId && index % 30 === 0) {
          alerts.push(
            alertRow({
              isOpen: true,
              monitorId,
              createdAt: new Date(NOW_MS - index * MINUTE),
            }),
          );
        }

        if (monitorId && index % 30 === 10) {
          alerts.push(
            alertRow({
              isOpen: false,
              monitorId,
              createdAt: new Date(NOW_MS - index * MINUTE),
            }),
          );
        }
      }

      await insertMany("DataCheck", checks);
      await insertMany("Alert", alerts);
    };

    // Alerts about late tables, a failed pipeline and the database that could not be read.
    const seedDataAlerts: (
      pipelineIds: Array<ObjectID>,
    ) => Promise<void> = async (
      pipelineIds: Array<ObjectID>,
    ): Promise<void> => {
      const alerts: Array<Dictionary<unknown>> = [];
      const dataAlerts: Array<Dictionary<unknown>> = [];

      const about: (
        subject: Dictionary<unknown>,
        isOpen: boolean,
        createdAt: Date,
      ) => void = (
        subject: Dictionary<unknown>,
        isOpen: boolean,
        createdAt: Date,
      ): void => {
        const alert: Dictionary<unknown> & { _id: ObjectID } = alertRow({
          isOpen,
          createdAt,
        });

        alerts.push(alert);
        dataAlerts.push({
          _id: ObjectID.generate(),
          projectId: project,
          alertId: alert._id,
          dataAssetId: null,
          dataStoreId: null,
          dataPipelineId: null,
          createdAt,
          version: 1,
          ...subject,
        });
      };

      for (const table of tables) {
        if (table.index % 100 === 0 || table.index % 100 === 50) {
          about(
            {
              dataAssetId: table.id,
              dataStoreId: storeIds[table.storeIndex]!,
            },
            table.index % 100 === 0,
            new Date(NOW_MS - (table.index % 500) * MINUTE),
          );
        }
      }

      about({ dataPipelineId: pipelineIds[0]! }, true, new Date(NOW_MS - HOUR));
      about(
        { dataStoreId: storeIds[FAILED_STORE]! },
        true,
        new Date(NOW_MS - 2 * HOUR),
      );

      await insertMany("Alert", alerts);
      await insertMany("DataAlert", dataAlerts);
    };

    const seedPipelines: () => Promise<Array<ObjectID>> = async (): Promise<
      Array<ObjectID>
    > => {
      const ids: Array<ObjectID> = [];
      const rows: Array<Dictionary<unknown>> = [];
      const owners: Array<Dictionary<unknown>> = [];

      for (let index: number = 0; index < PIPELINE_COUNT; index++) {
        const id: ObjectID = ObjectID.generate();
        ids.push(id);

        const lastRunStartedAt: Date =
          index % 10 === 5
            ? new Date(NOW_MS - 3 * HOUR - index * MINUTE)
            : new Date(NOW_MS - 30 * MINUTE);
        const isStopped: boolean = index === 7;

        rows.push({
          _id: id,
          projectId: project,
          jobNamespace: "airflow",
          jobName: `job_${String(index).padStart(2, "0")}`,
          pipelineKey: `airflow/job_${index}`,
          lastRunState: index % 10 === 0 ? "FAIL" : "COMPLETE",
          lastRunStartedAt,
          lastRunEndedAt: new Date(lastRunStartedAt.getTime() + 10 * MINUTE),
          lastFailureAt:
            index % 10 === 0 ? new Date(lastRunStartedAt.getTime()) : null,
          lastErrorMessage: index % 10 === 0 ? "Task failed" : null,
          expectedRunIntervalInSeconds: 60 * 60,
          lateAt: getDataPipelineLateAt({
            lastRunStartedAt,
            expectedRunIntervalInSeconds: 60 * 60,
          }),
          circuitBreakerStoppedAt: isStopped ? new Date(NOW_MS - HOUR) : null,
          // Stopped for a Finance table, and for one of no label.
          circuitBreakerReasons: isStopped
            ? [tableByIndex.get(10)!, tableByIndex.get(30)!].map(
                (table: SeededTable) => {
                  return {
                    kind: DataCircuitBreakerReasonKind.TableLate,
                    dataAssetId: table.id.toString(),
                    table: table.assetKey,
                    database: `warehouse-${String(table.storeIndex).padStart(2, "0")}`,
                    check: null,
                    dataCheckId: null,
                    lateBySeconds: 3600,
                  };
                },
              )
            : null,
          version: 1,
        });

        if (index % 5 === 0) {
          owners.push({
            _id: ObjectID.generate(),
            projectId: project,
            userId: ownedOnly.userId,
            dataPipelineId: id,
            version: 1,
          });
        }
      }

      await insertMany("DataPipeline", rows);
      await insertMany("DataPipelineOwnerUser", owners);

      return ids;
    };

    const seedProductsAndReconciliations: () => Promise<void> =
      async (): Promise<void> => {
        await insertMany(
          "DataProduct",
          [0, 1, 2, 3].map((index: number): Dictionary<unknown> => {
            return {
              _id: ObjectID.generate(),
              projectId: project,
              name: `Product ${index}`,
              status:
                index < 2 ? DataProductStatus.Late : DataProductStatus.OnTime,
              statusChangedAt: new Date(NOW_MS - (index + 1) * HOUR),
              lateTableCount: index < 2 ? 3 : 0,
              version: 1,
            };
          }),
        );

        await insertMany(
          "DataReconciliation",
          [
            DataReconciliationStatus.Drifted,
            DataReconciliationStatus.Failed,
            DataReconciliationStatus.InStep,
            DataReconciliationStatus.InStep,
          ].map(
            (
              status: DataReconciliationStatus,
              index: number,
            ): Dictionary<unknown> => {
              return {
                _id: ObjectID.generate(),
                projectId: project,
                name: `Reconciliation ${index}`,
                toleranceType: DataReconciliationToleranceType.Percent,
                tolerance: 1,
                sourceMeasure: DataReconciliationMeasure.RowCount,
                targetMeasure: DataReconciliationMeasure.RowCount,
                status,
                statusMessage:
                  status === DataReconciliationStatus.InStep
                    ? null
                    : "The two sides differ.",
                statusChangedAt: new Date(NOW_MS - (index + 1) * HOUR),
                version: 1,
              };
            },
          ),
        );
      };

    /*
     * The tables' timelines (#12987): columns added over the last ten days -
     * inside the Overview's window of seven, and before it - columns removed
     * in the last hours, dropped tables' among them, and tables found, which
     * are no schema change.
     */
    const seedTimelines: () => Promise<void> = async (): Promise<void> => {
      const rows: Array<Dictionary<unknown>> = [];

      const event: (
        table: SeededTable,
        type: DataAssetFeedEventType,
        postedAt: Date,
      ) => void = (
        table: SeededTable,
        type: DataAssetFeedEventType,
        postedAt: Date,
      ): void => {
        rows.push({
          _id: ObjectID.generate(),
          projectId: project,
          dataAssetId: table.id,
          dataAssetFeedEventType: type,
          feedInfoInMarkdown: `${type} on **${table.assetKey}**`,
          displayColor: "#000000",
          postedAt,
          version: 1,
        });
      };

      for (const table of tables) {
        if (table.index % 40 === 1) {
          event(
            table,
            DataAssetFeedEventType.ColumnAdded,
            new Date(
              NOW_MS -
                (Math.floor(table.index / 40) % 10) * 24 * HOUR -
                (table.index % 37) * MINUTE,
            ),
          );
        }

        if (table.index % 200 === 13) {
          event(
            table,
            DataAssetFeedEventType.ColumnRemoved,
            new Date(NOW_MS - HOUR - table.index * SECOND),
          );
        }

        if (table.index % 25 === 2) {
          event(
            table,
            DataAssetFeedEventType.AssetDiscovered,
            new Date(NOW_MS - 2 * 24 * HOUR),
          );
        }
      }

      await insertMany("DataAssetFeed", rows);
    };

    const seedReaders: () => Promise<void> = async (): Promise<void> => {
      await harness.insertMember({
        userId: member.userId,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertMember({
        userId: viewer.userId,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.TelemetryViewer,
      });
      await harness.insertMember({
        userId: labelled.userId,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ReadDataAsset,
        labelIds: [finance],
      });

      // Reads what they own: a grant of the Owned scope.
      const ownedTeam: ObjectID = ObjectID.generate();

      await harness.insert("User", {
        _id: ownedOnly.userId,
        name: "Owner of some tables",
        email: `${ownedOnly.userId.toString()}@example.com`,
        slug: ownedOnly.userId.toString(),
        version: 1,
      });
      await harness.insert("Team", {
        _id: ownedTeam,
        projectId: project,
        name: "Owners",
        slug: ownedTeam.toString(),
        version: 1,
      });
      await harness.insert("TeamMember", {
        _id: ObjectID.generate(),
        projectId: project,
        teamId: ownedTeam,
        userId: ownedOnly.userId,
        hasAcceptedInvitation: true,
        version: 1,
      });
      await harness.insert("TeamPermission", {
        _id: ObjectID.generate(),
        projectId: project,
        teamId: ownedTeam,
        permission: Permission.ReadDataAsset,
        isBlockPermission: false,
        scope: PermissionScope.Owned,
        version: 1,
      });

      // The team some tables are owned by, named for the owner list.
      await harness.insert("Team", {
        _id: ownersTeam,
        projectId: project,
        name: "Data platform",
        slug: ownersTeam.toString(),
        version: 1,
      });
    };

    // The props the route read with, for each reader: today's computation reads with the same.
    const propsOf: Map<string, DatabaseCommonInteractionProps> = new Map();

    const readIssues: (
      reader: Reader,
      body: JSONObject,
    ) => Promise<DataObservabilityIssuesResponse> = async (
      reader: Reader,
      body: JSONObject,
    ): Promise<DataObservabilityIssuesResponse> => {
      return (await harness.postJsonObject({
        uri: DATA_OBSERVABILITY_API_ROUTES.issues,
        body,
        userId: reader.userId,
        projectId: project,
      })) as unknown as DataObservabilityIssuesResponse;
    };

    // Every item the route answers, a page of the most at a time.
    const readEveryIssue: (
      reader: Reader,
      filters?: JSONObject,
    ) => Promise<DataObservabilityIssuesResponse> = async (
      reader: Reader,
      filters: JSONObject = {},
    ): Promise<DataObservabilityIssuesResponse> => {
      const first: DataObservabilityIssuesResponse = await readIssues(reader, {
        ...filters,
        skip: 0,
        limit: MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
      });
      const items: Array<DataAttentionItem> = [...first.items];

      for (
        let skip: number = MAX_DATA_OBSERVABILITY_ISSUES_PAGE;
        skip < first.count;
        skip += MAX_DATA_OBSERVABILITY_ISSUES_PAGE
      ) {
        items.push(
          ...(
            await readIssues(reader, {
              ...filters,
              skip,
              limit: MAX_DATA_OBSERVABILITY_ISSUES_PAGE,
            })
          ).items,
        );
      }

      return { ...first, items, skip: 0, limit: items.length };
    };

    interface TodaysIssues {
      answer: DataObservabilityIssuesResponse;
      // How many tables it read to find the late ones.
      tablesRead: number;
      // The databases listed, each with its late tables: by id, in order.
      stores: Array<[string, number]>;
    }

    /*
     * TODAY'S COMPUTATION, as DataObservabilityAPI.readAttentionState and
     * getStoreSummaries worked it out before #12739: every table the
     * reader may read, read; the late ones, and each database's late count,
     * worked out in memory; the databases a narrowed reader sees, those
     * holding a table they may read. The rest of the answer - checks,
     * pipelines, products, reconciliations, alerts, owners, the page - is
     * the attention reader's and the Issues page's own, read the same way.
     */
    const todaysIssues: (data: {
      props: DatabaseCommonInteractionProps;
      request: DataObservabilityIssuesRequest;
      // The databases the route listed: their other fields are read the same way.
      routeStores: Array<DataObservabilityStoreSummary>;
    }) => Promise<TodaysIssues> = async (data: {
      props: DatabaseCommonInteractionProps;
      request: DataObservabilityIssuesRequest;
      routeStores: Array<DataObservabilityStoreSummary>;
    }): Promise<TodaysIssues> => {
      const scope: DataObservabilityScope =
        await DataObservabilityReadScope.get(project, data.props);
      const assets: Array<DataAsset> = await DataAssetService.findBy({
        query: scope.assetQuery,
        select: {
          _id: true,
          assetKey: true,
          assetKind: true,
          dataStoreId: true,
          dataStoreName: true,
          lastChangedAt: true,
          updateIntervalInSeconds: true,
          isDropped: true,
          unreadSince: true,
          sizeInBytes: true,
        },
        skip: 0,
        limit: 50_000,
        props: { isRoot: true },
      });

      const lateByStore: Map<string, number> = new Map();
      const storesWithReadableTables: Set<string> = new Set();
      const lateAssets: Array<DataObservabilityOverviewAsset> = [];

      for (const asset of assets) {
        if (!asset.dataStoreId) {
          continue;
        }

        storesWithReadableTables.add(asset.dataStoreId.toString());

        if (asset.isDropped || !asset.id) {
          continue;
        }

        const result: DataAssetFreshnessResult = getDataAssetFreshness({
          kind: asset.assetKind,
          lastChangedAt: asset.lastChangedAt,
          updateIntervalInSeconds: asset.updateIntervalInSeconds,
          now: NOW,
        });

        if (result.freshness === DataAssetFreshness.Late) {
          const key: string = asset.dataStoreId.toString();
          lateByStore.set(key, (lateByStore.get(key) || 0) + 1);

          lateAssets.push({
            dataAssetId: asset.id.toString(),
            assetKey: asset.assetKey || "",
            dataStoreId: asset.dataStoreId?.toString() || null,
            dataStoreName: asset.dataStoreName || "",
            lastChangedAt: asset.lastChangedAt
              ? OneUptimeDate.fromString(asset.lastChangedAt).toISOString()
              : null,
            updateIntervalInSeconds: asset.updateIntervalInSeconds ?? null,
            overdueBySeconds: result.overdueBySeconds,
          });
        }
      }

      lateAssets.sort(
        (
          a: DataObservabilityOverviewAsset,
          b: DataObservabilityOverviewAsset,
        ) => {
          return b.overdueBySeconds - a.overdueBySeconds;
        },
      );

      // Every connected database of the project, by name, as the route reads them.
      const stores: Array<[string, number]> = storeIds
        .map((id: ObjectID, index: number): [string, string] => {
          return [`warehouse-${String(index).padStart(2, "0")}`, id.toString()];
        })
        .sort((a: [string, string], b: [string, string]) => {
          return a[0].localeCompare(b[0]);
        })
        .filter((store: [string, string]): boolean => {
          return scope.isWholeProject || storesWithReadableTables.has(store[1]);
        })
        .map((store: [string, string]): [string, number] => {
          return [store[1], lateByStore.get(store[1]) || 0];
        });

      const attention: DataObservabilityAttention =
        await DataObservabilityAttentionReader.read({
          projectId: project,
          now: NOW,
          reader: data.props,
          stores: data.routeStores,
          lateAssets,
          scope,
        });

      return {
        answer: await DataObservabilityIssues.answer({
          request: data.request,
          items: attention.items,
          storeIdByCheckId: attention.storeIdByCheckId,
          stores: data.routeStores,
          reader: data.props,
        }),
        tablesRead: assets.length,
        stores,
      };
    };

    // The Overview's figures of the tables, and its schema changes (#12987).
    interface OverviewFigures {
      assetCount: number;
      droppedAssetCount: number;
      unusedAssetCount: number;
      unusedSizeInBytes: number;
      schemaChangeCount: number;
      recentChanges: Array<DataObservabilityOverviewChange>;
    }

    const figuresOf: (
      overview: DataObservabilityOverview,
    ) => OverviewFigures = (
      overview: DataObservabilityOverview,
    ): OverviewFigures => {
      return {
        assetCount: overview.assetCount,
        droppedAssetCount: overview.droppedAssetCount,
        unusedAssetCount: overview.unusedAssetCount,
        unusedSizeInBytes: overview.unusedSizeInBytes,
        schemaChangeCount: overview.schemaChangeCount,
        recentChanges: overview.recentChanges,
      };
    };

    /*
     * TODAY'S OVERVIEW FIGURES, as getOverview worked them out before
     * #12987: every table its reader may read, read; the tables, the
     * dropped ones and the unused ones counted in memory; a narrowed
     * reader's schema changes scoped by the ids of those tables.
     */
    const todaysOverviewFigures: (
      props: DatabaseCommonInteractionProps,
    ) => Promise<OverviewFigures> = async (
      props: DatabaseCommonInteractionProps,
    ): Promise<OverviewFigures> => {
      const scope: DataObservabilityScope =
        await DataObservabilityReadScope.get(project, props);
      const assets: Array<DataAsset> = await DataAssetService.findBy({
        query: scope.assetQuery,
        select: {
          _id: true,
          assetKey: true,
          assetKind: true,
          dataStoreId: true,
          dataStoreName: true,
          lastChangedAt: true,
          updateIntervalInSeconds: true,
          isDropped: true,
          unreadSince: true,
          sizeInBytes: true,
        },
        skip: 0,
        limit: 50_000,
        props: { isRoot: true },
      });
      let assetCount: number = 0;
      let droppedAssetCount: number = 0;
      let unusedAssetCount: number = 0;
      let unusedSizeInBytes: number = 0;

      for (const asset of assets) {
        if (asset.isDropped) {
          droppedAssetCount++;
          continue;
        }

        assetCount++;

        if (isDataAssetUnused({ unreadSince: asset.unreadSince, now: NOW })) {
          unusedAssetCount++;
          unusedSizeInBytes += asset.sizeInBytes || 0;
        }
      }

      const since: Date = OneUptimeDate.addRemoveDurationInDays(
        NOW,
        -SCHEMA_CHANGE_WINDOW_IN_DAYS,
      );
      const feedScope: Query<DataAssetFeed> = scope.isWholeProject
        ? { projectId: project }
        : {
            projectId: project,
            dataAssetId: QueryHelper.any(
              assets
                .map((asset: DataAsset): string => {
                  return asset.id?.toString() || "";
                })
                .filter(Boolean),
            ),
          };
      const schemaChangeCount: number = (
        await DataAssetFeedService.countBy({
          query: {
            ...feedScope,
            dataAssetFeedEventType: new Includes(SCHEMA_CHANGE_EVENTS),
            postedAt: QueryHelper.greaterThanEqualTo(since),
          },
          props: { isRoot: true },
        })
      ).toNumber();
      const recentFeed: Array<DataAssetFeed> =
        await DataAssetFeedService.findBy({
          query: {
            ...feedScope,
            dataAssetFeedEventType: new Includes(SCHEMA_CHANGE_EVENTS),
          },
          select: {
            _id: true,
            dataAssetId: true,
            dataAssetFeedEventType: true,
            feedInfoInMarkdown: true,
            postedAt: true,
            dataAsset: { assetKey: true, dataStoreName: true },
          },
          sort: { postedAt: SortOrder.Descending },
          skip: 0,
          limit: 10,
          props: { isRoot: true },
        });

      return {
        assetCount,
        droppedAssetCount,
        unusedAssetCount,
        unusedSizeInBytes,
        schemaChangeCount,
        recentChanges: recentFeed
          .filter((item: DataAssetFeed): boolean => {
            return Boolean(item.dataAssetId);
          })
          .map((item: DataAssetFeed): DataObservabilityOverviewChange => {
            return {
              dataAssetId: item.dataAssetId!.toString(),
              assetKey: item.dataAsset?.assetKey || "",
              dataStoreName: item.dataAsset?.dataStoreName || "",
              eventType: item.dataAssetFeedEventType || "",
              feedInfoInMarkdown: item.feedInfoInMarkdown || "",
              postedAt: item.postedAt
                ? OneUptimeDate.fromString(item.postedAt).toISOString()
                : null,
            };
          }),
      };
    };

    interface TodaysChecks {
      // The failing checks and those that could not run, worst first.
      items: Array<DataAttentionItem>;
      failingCheckCount: number;
      // The checks a person made: dbt's tests are dbt's.
      checkCount: number;
    }

    /*
     * TODAY'S CHECKS, as the attention reader read them before #12988:
     * every check its reader may read, read, and how each stands worked
     * out - the failing ones and those that could not run told of.
     */
    const todaysChecks: (
      props: DatabaseCommonInteractionProps,
    ) => Promise<TodaysChecks> = async (
      props: DatabaseCommonInteractionProps,
    ): Promise<TodaysChecks> => {
      const scope: DataObservabilityScope =
        await DataObservabilityReadScope.get(project, props);
      const checks: Array<DataCheck> = await DataCheckService.findBy({
        query: withConditions<DataCheck>(scope.checkQuery, {
          dataReconciliationId: QueryHelper.isNull(),
        }),
        select: {
          _id: true,
          name: true,
          checkType: true,
          dataAssetId: true,
          dataStoreId: true,
          dataAsset: { assetKey: true },
          isEnabled: true,
          lastRunAt: true,
          lastRunStatus: true,
          lastRunMessage: true,
          monitorId: true,
        },
        skip: 0,
        limit: 5_000,
        props: { isRoot: true },
      });
      const health: Map<string, DataCheckHealthAnswer> =
        await DataObservabilityAttentionReader.getCheckHealth({
          projectId: project,
          reader: props,
          checks,
        });
      const items: Array<DataAttentionItem> = [];
      let failingCheckCount: number = 0;

      for (const check of checks) {
        const answer: DataCheckHealthAnswer | undefined = health.get(
          check.id!.toString(),
        );

        if (answer?.health === DataCheckHealth.Failing) {
          failingCheckCount++;
        }

        if (
          answer?.health !== DataCheckHealth.Failing &&
          answer?.health !== DataCheckHealth.CouldNotRun
        ) {
          continue;
        }

        items.push({
          kind:
            answer.health === DataCheckHealth.Failing
              ? DataAttentionKind.CheckFailing
              : DataAttentionKind.CheckCouldNotRun,
          name: check.name || "",
          where: check.dataAsset?.assetKey || null,
          message: check.lastRunMessage || null,
          overdueBySeconds: 0,
          since: check.lastRunAt
            ? new Date(check.lastRunAt).toISOString()
            : null,
          dataStoreId: null,
          dataAssetId: check.dataAssetId?.toString() || null,
          dataPipelineId: null,
          dataCheckId: check.id!.toString(),
          dataProductId: null,
          dataReconciliationId: null,
          alert: answer.alert,
        });
      }

      return {
        items: sortDataAttentionItems(items),
        failingCheckCount,
        checkCount: checks.filter((check: DataCheck): boolean => {
          return check.checkType !== DataCheckType.DbtTest;
        }).length,
      };
    };

    const readOverview: (
      reader: Reader,
    ) => Promise<DataObservabilityOverview> = async (
      reader: Reader,
    ): Promise<DataObservabilityOverview> => {
      return (await harness.postJsonObject({
        uri: DATA_OBSERVABILITY_API_ROUTES.overview,
        body: {},
        userId: reader.userId,
        projectId: project,
      })) as unknown as DataObservabilityOverview;
    };

    const storesOf: (
      answer: DataObservabilityIssuesResponse,
    ) => Array<[string, number]> = (
      answer: DataObservabilityIssuesResponse,
    ): Array<[string, number]> => {
      return answer.stores.map(
        (store: DataObservabilityStoreSummary): [string, number] => {
          return [store.dataStoreId, store.lateAssetCount];
        },
      );
    };

    const time: (read: () => Promise<unknown>) => Promise<Timing> = async (
      read: () => Promise<unknown>,
    ): Promise<Timing> => {
      const times: Array<number> = [];

      // Once untimed: the first read of a connection plans and caches what the rest reuse.
      await read();

      for (let run: number = 0; run < TIMED_READS; run++) {
        const startedAt: bigint = process.hrtime.bigint();
        await read();
        times.push(Number(process.hrtime.bigint() - startedAt) / 1e6);
      }

      return median(times);
    };

    beforeAll(async () => {
      await harness.setUp();

      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date(NOW_MS);
      });

      // The props each read is made with, as the route worked them out.
      const get: typeof DataObservabilityReadScope.get =
        DataObservabilityReadScope.get.bind(DataObservabilityReadScope);

      jest
        .spyOn(DataObservabilityReadScope, "get")
        .mockImplementation(
          async (
            projectId: ObjectID,
            props: DatabaseCommonInteractionProps | undefined | null,
          ): Promise<DataObservabilityScope> => {
            if (props?.userId) {
              propsOf.set(props.userId.toString(), props);
            }

            return await get(projectId, props);
          },
        );

      await harness.insertProject(project, "Acme");
      await harness.insertLabel({
        id: finance,
        projectId: project,
        name: "Finance",
      });
      await seedReaders();
      await seedStores();
      await seedTables();
      await seedLabelsAndOwners();
      await seedAlertStates();
      await seedChecks();
      await seedDataAlerts(await seedPipelines());
      await seedProductsAndReconciliations();
      await seedTimelines();

      for (const table of [
        "DataAsset",
        "DataAssetLabel",
        "DataAssetOwnerUser",
        "DataAssetOwnerTeam",
        "DataAssetFeed",
        "DataCheck",
        "DataAlert",
        "Alert",
        "DataStore",
        "DataStoreLabel",
      ]) {
        await harness.analyze(table);
      }

      // Each reader's props, read once.
      for (const reader of READERS) {
        await readIssues(reader, { skip: 0, limit: 1 });
      }
    }, 300_000);

    afterAll(async () => {
      await harness.tearDown();
    });

    const todaysFor: (
      reader: Reader,
      request: DataObservabilityIssuesRequest,
      routeStores: Array<DataObservabilityStoreSummary>,
    ) => Promise<TodaysIssues> = async (
      reader: Reader,
      request: DataObservabilityIssuesRequest,
      routeStores: Array<DataObservabilityStoreSummary>,
    ): Promise<TodaysIssues> => {
      const props: DatabaseCommonInteractionProps | undefined = propsOf.get(
        reader.userId.toString(),
      );

      expect(props).toBeDefined();

      return await todaysIssues({ props: props!, request, routeStores });
    };

    for (const reader of [member, viewer, labelled, ownedOnly]) {
      test(`${reader.name}: every issue, in today's order, with today's counts, owners and databases`, async () => {
        const route: DataObservabilityIssuesResponse =
          await readEveryIssue(reader);
        const today: TodaysIssues = await todaysFor(
          reader,
          { skip: 0, limit: 1_000_000 },
          route.stores,
        );

        // Something to compare: late tables and the rest, for every reader.
        expect(
          route.items.filter((item: DataAttentionItem): boolean => {
            return item.kind === DataAttentionKind.TableLate;
          }).length,
        ).toBeGreaterThan(100);
        expect(route.totalCount).toBeGreaterThan(100);

        expect(storesOf(route)).toEqual(today.stores);
        expect(route.items.length).toBe(today.answer.items.length);
        expect(route.items).toEqual(today.answer.items);
        expect({
          count: route.count,
          totalCount: route.totalCount,
          owners: route.owners,
        }).toEqual({
          count: today.answer.count,
          totalCount: today.answer.totalCount,
          owners: today.answer.owners,
        });
      }, 300_000);
    }

    test("the late tables are the ones past their rhythm: no view, no dropped table, none of unknown rhythm, and late only once a whole second is past", async () => {
      const route: DataObservabilityIssuesResponse = await readEveryIssue(
        member,
        { kinds: [DataAttentionKind.TableLate] },
      );
      const lateIds: Set<string> = new Set(
        route.items.map((item: DataAttentionItem): string => {
          return item.dataAssetId || "";
        }),
      );
      const expectedLate: Array<SeededTable> = tables.filter(
        (table: SeededTable): boolean => {
          return (
            (isLateTable(table.index) && table.index < TABLE_COUNT) ||
            table.index === JUST_LATE_TABLE
          );
        },
      );

      expect(route.count).toBe(expectedLate.length);
      expect(lateIds).toEqual(
        new Set(
          expectedLate.map((table: SeededTable): string => {
            return table.id.toString();
          }),
        ),
      );
      expect(
        route.items.find((item: DataAttentionItem): boolean => {
          return (
            item.dataAssetId ===
            tableByIndex.get(JUST_LATE_TABLE)!.id.toString()
          );
        })?.overdueBySeconds,
      ).toBe(1);
      expect(
        lateIds.has(tableByIndex.get(ALMOST_LATE_TABLE)!.id.toString()),
      ).toBe(false);
    }, 300_000);

    test("the menu counts exactly the late tables Issues lists, for every reader, by the same index", async () => {
      for (const reader of READERS) {
        const listed: number = (
          await readIssues(reader, {
            kinds: [DataAttentionKind.TableLate],
            limit: 1,
          })
        ).count;
        const counted: number = (
          await DataObservabilityAttentionCount.countEach({
            projectId: project,
            now: NOW,
            scope: await DataObservabilityReadScope.get(
              project,
              propsOf.get(reader.userId.toString())!,
            ),
          })
        ).lateTables;

        expect({ reader: reader.name, counted }).toEqual({
          reader: reader.name,
          counted: listed,
        });
      }
    }, 300_000);

    for (const filters of [
      { kinds: [DataAttentionKind.TableLate, DataAttentionKind.CheckFailing] },
      { alert: DataObservabilityIssueAlertFilter.Open },
      { alert: DataObservabilityIssueAlertFilter.None, skip: 40 },
      { owner: "none" },
    ] as Array<JSONObject>) {
      test(`a telemetry viewer's filtered page (${JSON.stringify(filters)}) is today's`, async () => {
        const firstPage: DataObservabilityIssuesResponse = await readIssues(
          viewer,
          { ...filters, limit: 25 },
        );
        const today: TodaysIssues = await todaysFor(
          viewer,
          DataObservabilityIssues.readRequest({ ...filters, limit: 25 }),
          firstPage.stores,
        );

        expect(firstPage.count).toBeGreaterThan(0);
        expect(firstPage).toEqual(today.answer);
      }, 300_000);
    }

    test("a database's filter is today's, for the database that could not be read and for one read as usual", async () => {
      for (const storeIndex of [FAILED_STORE, 3]) {
        const filters: JSONObject = {
          dataStoreId: storeIds[storeIndex]!.toString(),
          limit: 100,
        };
        const page: DataObservabilityIssuesResponse = await readIssues(
          member,
          filters,
        );
        const today: TodaysIssues = await todaysFor(
          member,
          DataObservabilityIssues.readRequest(filters),
          page.stores,
        );

        expect(page.count).toBeGreaterThan(0);
        expect(page).toEqual(today.answer);
      }
    }, 300_000);

    test("the route reads no table that is not late: today's read every table its reader may read", async () => {
      for (const reader of READERS) {
        const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
          DataAssetService,
          "findBy",
        );
        const route: DataObservabilityIssuesResponse = await readIssues(
          reader,
          { skip: 0, limit: 5 },
        );
        const rowsRead: number = (
          await Promise.all(
            findBy.mock.results.map(
              async (result: { value: unknown }): Promise<number> => {
                return ((await result.value) as Array<unknown>).length;
              },
            ),
          )
        ).reduce((sum: number, rows: number) => {
          return sum + rows;
        }, 0);

        findBy.mockRestore();

        const lateTables: number = (
          await readIssues(reader, {
            kinds: [DataAttentionKind.TableLate],
            limit: 1,
          })
        ).count;
        const today: TodaysIssues = await todaysFor(
          reader,
          { skip: 0, limit: 5 },
          route.stores,
        );

        // The late tables, and the two a stopped pipeline names: never the rest.
        expect({ reader: reader.name, rowsRead }).toEqual({
          reader: reader.name,
          rowsRead: expect.any(Number),
        });
        expect(rowsRead).toBeLessThanOrEqual(lateTables + 2);
        expect(today.tablesRead).toBeGreaterThan(lateTables * 2);
      }
    }, 300_000);

    // Home's one request, as the Dashboard sends it.
    const readHome: (
      reader: Reader,
      body: JSONObject,
    ) => Promise<JSONObject> = async (
      reader: Reader,
      body: JSONObject,
    ): Promise<JSONObject> => {
      return await harness.postJsonObject({
        uri: DASHBOARD_HOME_OVERVIEW_ROUTE,
        body,
        userId: reader.userId,
        projectId: project,
      });
    };

    test("Home's one request reads Data Observability's issues as the Issues page reads them, for every reader: its first five, and how many", async () => {
      for (const reader of READERS) {
        const home: JSONObject = await readHome(reader, {
          signals: [HomeOverviewSignal.OpenDataObservabilityIssues],
        });
        const issues: DataObservabilityIssuesResponse = await readIssues(
          reader,
          { skip: 0, limit: HOME_ATTENTION_LIST_LIMIT },
        );

        expect(issues.items).toHaveLength(HOME_ATTENTION_LIST_LIMIT);
        expect({
          reader: reader.name,
          signal: home[HomeOverviewSignal.OpenDataObservabilityIssues],
        }).toEqual({
          reader: reader.name,
          signal: {
            items: JSON.parse(JSON.stringify(issues.items)),
            count: issues.totalCount,
          },
        });
      }
    }, 300_000);

    test("the Overview's figures and schema changes are today's for every reader: counted, where every table was read (#12987)", async () => {
      for (const reader of READERS) {
        const overview: DataObservabilityOverview = await readOverview(reader);
        const today: OverviewFigures = await todaysOverviewFigures(
          propsOf.get(reader.userId.toString())!,
        );

        expect({ reader: reader.name, figures: figuresOf(overview) }).toEqual({
          reader: reader.name,
          figures: today,
        });
      }

      // Something to compare: tables of every kind, and schema changes, for the whole project.
      const whole: OverviewFigures = figuresOf(await readOverview(member));

      expect(whole.assetCount).toBeGreaterThan(19_000);
      expect(whole.droppedAssetCount).toBe(400);
      expect(whole.unusedAssetCount).toBeGreaterThan(3_000);
      expect(whole.unusedSizeInBytes).toBeGreaterThan(0);
      expect(whole.schemaChangeCount).toBeGreaterThan(100);
      expect(whole.recentChanges).toHaveLength(10);

      // A narrowed reader's schema changes are their tables' alone.
      const owned: OverviewFigures = figuresOf(await readOverview(ownedOnly));

      expect(owned.schemaChangeCount).toBeGreaterThan(0);
      expect(owned.schemaChangeCount).toBeLessThan(whole.schemaChangeCount);
      expect(owned.assetCount).toBeLessThan(whole.assetCount / 5);
    }, 300_000);

    test("the checks told of are today's for every reader - the failing, those that could not run, in order - though only the checks that can need someone are read (#12988)", async () => {
      // How many checks each reader's Issues read, and how many a person made of those they may read.
      const reads: Map<Reader, { checksRead: number; checkCount: number }> =
        new Map();

      for (const reader of READERS) {
        const props: DatabaseCommonInteractionProps = propsOf.get(
          reader.userId.toString(),
        )!;
        const today: TodaysChecks = await todaysChecks(props);
        const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
          DataCheckService,
          "findBy",
        );
        const every: DataObservabilityIssuesResponse = await readEveryIssue(
          reader,
          {
            kinds: [
              DataAttentionKind.CheckFailing,
              DataAttentionKind.CheckCouldNotRun,
            ],
          },
        );
        const checksRead: number = (
          await Promise.all(
            findBy.mock.results.map(
              async (result: { value: unknown }): Promise<number> => {
                return ((await result.value) as Array<unknown>).length;
              },
            ),
          )
        ).reduce((sum: number, rows: number) => {
          return sum + rows;
        }, 0);

        findBy.mockRestore();

        const overview: DataObservabilityOverview = await readOverview(reader);

        expect({
          reader: reader.name,
          items: every.items,
          failingCheckCount: overview.failingCheckCount,
          checkCount: overview.setup.checkCount,
        }).toEqual({
          reader: reader.name,
          items: JSON.parse(JSON.stringify(today.items)),
          failingCheckCount: today.failingCheckCount,
          checkCount: today.checkCount,
        });

        reads.set(reader, { checksRead, checkCount: today.checkCount });
      }

      /*
       * Read: the checks with an alert, and those whose last run failed or
       * errored - 150 of a thousand here - never the rest.
       */
      for (const reader of [member, viewer]) {
        expect(reads.get(reader)!.checkCount).toBeGreaterThan(900);
        expect(reads.get(reader)!.checksRead).toBeLessThan(200);
      }

      // Something to compare: failing checks and checks that could not run.
      expect(
        (await todaysChecks(propsOf.get(member.userId.toString())!)).items
          .length,
      ).toBeGreaterThan(50);
    }, 300_000);

    test("the Overview reads no table for its figures, and a narrowed reader's tables' ids alone (#12987)", async () => {
      for (const reader of READERS) {
        const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
          DataAssetService,
          "findBy",
        );

        await readOverview(reader);

        const selects: Array<Record<string, unknown>> = (
          findBy.mock.calls as Array<Array<{ select: Record<string, unknown> }>>
        ).map((call: Array<{ select: Record<string, unknown> }>) => {
          return call[0]!.select;
        });

        findBy.mockRestore();

        const reads: Array<string> = selects.map(
          (select: Record<string, unknown>): string => {
            return Object.keys(select).sort().join(",");
          },
        );
        const lateTables: string =
          "_id,assetKey,assetKind,dataStoreId,dataStoreName,lastChangedAt,updateIntervalInSeconds";

        // The late tables' read once, and otherwise tables' ids alone: never their rows.
        expect({
          reader: reader.name,
          lateTablesReads: reads.filter((read: string): boolean => {
            return read === lateTables;
          }).length,
          otherReads: reads.filter((read: string): boolean => {
            return read !== lateTables && read !== "_id";
          }),
        }).toEqual({ reader: reader.name, lateTablesReads: 1, otherReads: [] });

        // A reader of the whole project needs no table's id; a narrowed one, its tables', for their schema changes.
        expect({
          reader: reader.name,
          readsIds: reads.includes("_id"),
        }).toEqual({
          reader: reader.name,
          readsIds: !(reader === member || reader === viewer),
        });
      }
    }, 300_000);

    test("timing: the Overview, against today's computation of its figures beside what needs someone", async () => {
      const lines: Array<string> = [];
      const ratios: Map<Reader, number> = new Map();

      for (const reader of READERS) {
        const props: DatabaseCommonInteractionProps = propsOf.get(
          reader.userId.toString(),
        )!;

        const overview: Timing = await time(async () => {
          await readOverview(reader);
        });
        // As the Overview read before #12987: every table, beside what needs someone.
        const today: Timing = await time(async () => {
          await Promise.all([
            DataObservabilityAPI.readAttentionState({
              projectId: project,
              now: NOW,
              reader: props,
            }),
            todaysOverviewFigures(props),
          ]);
        });

        ratios.set(reader, today.median / overview.median);
        lines.push(
          `${reader.name}: the Overview ${overview.median.toFixed(1)} ms (slowest ${overview.slowest.toFixed(1)}), today's computation ${today.median.toFixed(1)} ms (slowest ${today.slowest.toFixed(1)})`,
        );
      }

      // eslint-disable-next-line no-console
      console.log(
        [
          `The Overview, ${TABLE_COUNT} tables (${TABLE_COUNT / 10} late), ${CHECK_COUNT} checks, median of ${TIMED_READS}:`,
          ...lines,
        ].join("\n"),
      );

      // A reader of the whole project read every table for the figures: in a fraction of the time now.
      for (const reader of [member, viewer]) {
        expect({
          reader: reader.name,
          isUnderHalfOfToday: ratios.get(reader)! > 2,
        }).toEqual({ reader: reader.name, isUnderHalfOfToday: true });
      }
    }, 600_000);

    test("timing: Home's whole request, with Data Observability's issues among its signals and without", async () => {
      // A project member reads every part and total, as Home asks for them.
      const whole: JSONObject = {
        parts: [...HOME_OVERVIEW_PARTS],
        totals: [...HOME_OVERVIEW_TOTALS],
      };
      const withIssues: JSONObject = {
        ...whole,
        signals: [HomeOverviewSignal.OpenDataObservabilityIssues],
      };

      // Read in time: never answered late, for the Dashboard to read again.
      expect(
        (await readHome(member, withIssues))[
          HomeOverviewSignal.OpenDataObservabilityIssues
        ],
      ).toEqual({ items: expect.any(Array), count: expect.any(Number) });

      const without: Timing = await time(async () => {
        await readHome(member, whole);
      });
      const withThem: Timing = await time(async () => {
        await readHome(member, withIssues);
      });

      // eslint-disable-next-line no-console
      console.log(
        `Home's one request as a project member, ${TABLE_COUNT} tables (${TABLE_COUNT / 10} late), ${CHECK_COUNT} checks, median of ${TIMED_READS}: without Data Observability's issues ${without.median.toFixed(1)} ms (slowest ${without.slowest.toFixed(1)}), with them ${withThem.median.toFixed(1)} ms (slowest ${withThem.slowest.toFixed(1)})`,
      );

      expect(withThem.median).toBeGreaterThan(0);
    }, 600_000);

    test("timing: Home's first five, and the Issues page's first page, against today's computation", async () => {
      const lines: Array<string> = [];
      // How many times faster than today's computation, by reader.
      const ratios: Map<Reader, number> = new Map();

      for (const reader of READERS) {
        const props: DatabaseCommonInteractionProps = propsOf.get(
          reader.userId.toString(),
        )!;
        const stores: Array<DataObservabilityStoreSummary> = (
          await readIssues(reader, { skip: 0, limit: 1 })
        ).stores;

        const home: Timing = await time(async () => {
          await readIssues(reader, { skip: 0, limit: 5 });
        });
        const page: Timing = await time(async () => {
          await readIssues(reader, { skip: 0, limit: 25 });
        });
        const today: Timing = await time(async () => {
          await todaysIssues({
            props,
            request: { skip: 0, limit: 5 },
            routeStores: stores,
          });
        });

        ratios.set(reader, today.median / home.median);
        lines.push(
          `${reader.name}: Home's five ${home.median.toFixed(1)} ms (slowest ${home.slowest.toFixed(1)}), Issues' page ${page.median.toFixed(1)} ms (slowest ${page.slowest.toFixed(1)}), today's computation ${today.median.toFixed(1)} ms (slowest ${today.slowest.toFixed(1)})`,
        );
      }

      // eslint-disable-next-line no-console
      console.log(
        [
          `Data Observability's issues, ${TABLE_COUNT} tables (${TABLE_COUNT / 10} late), ${CHECK_COUNT} checks, median of ${TIMED_READS}:`,
          ...lines,
        ].join("\n"),
      );

      /*
       * Measured in the same run, on the same data, so a slow machine slows
       * both: a reader of the whole project waited for every table before,
       * and reads in a fifth of the time now. Half is a wide margin.
       */
      for (const reader of [member, viewer]) {
        expect({
          reader: reader.name,
          isUnderHalfOfToday: ratios.get(reader)! > 2,
        }).toEqual({ reader: reader.name, isUnderHalfOfToday: true });
      }
    }, 600_000);
  },
);
