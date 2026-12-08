import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import LogService from "../../../Server/Services/LogService";
import MetricService from "../../../Server/Services/MetricService";
import ProfileSampleService from "../../../Server/Services/ProfileSampleService";
import ProfileService from "../../../Server/Services/ProfileService";
import RumSessionService from "../../../Server/Services/RumSessionService";
import SecurityEventService from "../../../Server/Services/SecurityEventService";
import SpanService from "../../../Server/Services/SpanService";
import TelemetryUsageBillingService, {
  TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
  TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
  TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS,
  TelemetryUsageWindow,
} from "../../../Server/Services/TelemetryUsageBillingService";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHICH PROJECTS HAVE TELEMETRY TO STAGE (#12340).
 *
 * The daily usage report visits only the projects with something to report
 * (ee MeteredReportVisits). Of those Postgres knows nothing of, it asks
 * getProjectIdsWithTelemetry which have rows a telemetry product bills in
 * the staging window (getStagingWindow). These tests pin, with ClickHouse
 * answered here (AnalyticsProjectIdsWithRows tests the read itself):
 *
 *   - the window is the one staging stages: the 7 complete UTC days before
 *     today, both ends included;
 *   - every table staging reads is asked, with its own timestamp column,
 *     and the metric names never billed are left out;
 *   - each table is asked only about the projects not found yet, and once
 *     all are found no table is read at all;
 *   - a read that fails is not mistaken for "no telemetry".
 */

const PROJECT_A: ObjectID = new ObjectID(
  "0c1d2e3f-0000-4000-8000-00000000000a",
);
const PROJECT_B: ObjectID = new ObjectID(
  "0c1d2e3f-0000-4000-8000-00000000000b",
);
const PROJECT_C: ObjectID = new ObjectID(
  "0c1d2e3f-0000-4000-8000-00000000000c",
);

// Every table staging reads, in the order the report asks them.
const TABLES: Array<{
  name: string;
  service: { getProjectIdsWithRows: (...args: Array<never>) => unknown };
  timestampColumnName: string;
}> = [
  { name: "Log", service: LogService, timestampColumnName: "time" },
  { name: "Span", service: SpanService, timestampColumnName: "startTime" },
  { name: "Metric", service: MetricService, timestampColumnName: "time" },
  {
    name: "ExceptionInstance",
    service: ExceptionInstanceService,
    timestampColumnName: "time",
  },
  {
    name: "SecurityEvent",
    service: SecurityEventService,
    timestampColumnName: "time",
  },
  {
    name: "RumSession",
    service: RumSessionService,
    timestampColumnName: "startTime",
  },
  {
    name: "Profile",
    service: ProfileService,
    timestampColumnName: "startTime",
  },
  {
    name: "ProfileSample",
    service: ProfileSampleService,
    timestampColumnName: "time",
  },
];

interface TableRead {
  table: string;
  projectIds: Array<string>;
  timestampColumnName: string;
  startDate: Date;
  endDate: Date;
  excludeNames: Array<string> | undefined;
  excludeEntityTypes: Array<string> | undefined;
}

/*
 * Answers each table's read from `rowsIn` (the projects a table has rows
 * of), recording what each was asked.
 */
function answerReads(
  rowsIn: Record<string, Array<ObjectID>>,
  failing?: string,
): Array<TableRead> {
  const reads: Array<TableRead> = [];

  for (const table of TABLES) {
    jest
      .spyOn(table.service as never, "getProjectIdsWithRows" as never)
      .mockImplementation((async (data: {
        projectIds: Array<ObjectID>;
        timestampColumnName: string;
        startDate: Date;
        endDate: Date;
        excludeNames?: Array<string> | undefined;
        excludeEntityTypes?: Array<string> | undefined;
      }): Promise<Set<string>> => {
        reads.push({
          table: table.name,
          projectIds: data.projectIds.map((projectId: ObjectID): string => {
            return projectId.toString();
          }),
          timestampColumnName: data.timestampColumnName,
          startDate: data.startDate,
          endDate: data.endDate,
          excludeNames: data.excludeNames,
          excludeEntityTypes: data.excludeEntityTypes,
        });

        if (failing === table.name) {
          throw new Error("ClickHouse could not be reached");
        }

        const asked: Set<string> = new Set(
          data.projectIds.map((projectId: ObjectID): string => {
            return projectId.toString();
          }),
        );

        return new Set(
          (rowsIn[table.name] || [])
            .map((projectId: ObjectID): string => {
              return projectId.toString();
            })
            .filter((projectId: string): boolean => {
              return asked.has(projectId);
            }),
        );
      }) as never);
  }

  return reads;
}

const WINDOW: TelemetryUsageWindow = {
  startDate: new Date("2026-11-26T00:00:00.000Z"),
  endDate: new Date("2026-12-02T23:59:59.999Z"),
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TelemetryUsageBillingService.getStagingWindow", () => {
  test("is the 7 complete UTC days before today, both ends included", () => {
    expect(TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS).toBe(7);

    for (const now of [
      "2026-12-03T00:00:00.000Z",
      "2026-12-03T09:01:00.000Z",
      "2026-12-03T23:59:59.999Z",
    ]) {
      jest
        .spyOn(OneUptimeDate, "getCurrentDate")
        .mockReturnValue(new Date(now));

      expect(TelemetryUsageBillingService.getStagingWindow()).toEqual(WINDOW);
    }
  });

  test("crosses a month's end and a year's end as UTC days do", () => {
    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2027-01-02T03:00:00.000Z"));

    expect(TelemetryUsageBillingService.getStagingWindow()).toEqual({
      startDate: new Date("2026-12-26T00:00:00.000Z"),
      endDate: new Date("2027-01-01T23:59:59.999Z"),
    });
  });
});

describe("TelemetryUsageBillingService.getProjectIdsWithTelemetry", () => {
  test("asks every table staging reads, with its own timestamp column, and leaves out the metric names never billed", async () => {
    const reads: Array<TableRead> = answerReads({});

    expect(
      await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: [PROJECT_A],
        ...WINDOW,
      }),
    ).toEqual(new Set());

    expect(
      reads.map((read: TableRead) => {
        return [read.table, read.timestampColumnName];
      }),
    ).toEqual(
      TABLES.map((table: { name: string; timestampColumnName: string }) => {
        return [table.name, table.timestampColumnName];
      }),
    );

    for (const read of reads) {
      expect(read.startDate).toEqual(WINDOW.startDate);
      expect(read.endDate).toEqual(WINDOW.endDate);
      expect(read.excludeNames).toEqual(
        read.table === "Metric"
          ? [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES]
          : undefined,
      );
    }
  });

  test("leaves out of every table the resource types billing never bills, so a project of only monitor readings is not visited", async () => {
    const reads: Array<TableRead> = answerReads({});

    await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
      projectIds: [PROJECT_A],
      ...WINDOW,
    });

    expect(reads).toHaveLength(TABLES.length);

    for (const read of reads) {
      expect(read.excludeEntityTypes).toEqual([
        ...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
      ]);
    }

    expect(TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES).toEqual(
      expect.arrayContaining(["Monitor", "Incident", "Alert"]),
    );
  });

  test("asks each table only about the projects not found yet, and no table once all are found", async () => {
    const reads: Array<TableRead> = answerReads({
      Log: [PROJECT_A],
      Span: [PROJECT_A],
      Metric: [PROJECT_B],
      ExceptionInstance: [PROJECT_C],
    });

    expect(
      await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: [PROJECT_A, PROJECT_B, PROJECT_C],
        ...WINDOW,
      }),
    ).toEqual(
      new Set([
        PROJECT_A.toString(),
        PROJECT_B.toString(),
        PROJECT_C.toString(),
      ]),
    );

    expect(
      reads.map((read: TableRead) => {
        return [read.table, read.projectIds];
      }),
    ).toEqual([
      [
        "Log",
        [PROJECT_A.toString(), PROJECT_B.toString(), PROJECT_C.toString()],
      ],
      ["Span", [PROJECT_B.toString(), PROJECT_C.toString()]],
      ["Metric", [PROJECT_B.toString(), PROJECT_C.toString()]],
      ["ExceptionInstance", [PROJECT_C.toString()]],
    ]);
  });

  test("finds a project with only profiles, sessions or security events, in the last tables", async () => {
    const reads: Array<TableRead> = answerReads({
      SecurityEvent: [PROJECT_A],
      RumSession: [PROJECT_B],
      ProfileSample: [PROJECT_C],
    });

    expect(
      await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: [PROJECT_A, PROJECT_B, PROJECT_C],
        ...WINDOW,
      }),
    ).toEqual(
      new Set([
        PROJECT_A.toString(),
        PROJECT_B.toString(),
        PROJECT_C.toString(),
      ]),
    );
    expect(reads).toHaveLength(TABLES.length);
    expect(reads[TABLES.length - 1]!.projectIds).toEqual([
      PROJECT_C.toString(),
    ]);
  });

  test("reads nothing for no projects", async () => {
    const reads: Array<TableRead> = answerReads({});

    expect(
      await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: [],
        ...WINDOW,
      }),
    ).toEqual(new Set());
    expect(reads).toHaveLength(0);
  });

  test("a read that fails throws: it is never taken for no telemetry", async () => {
    const reads: Array<TableRead> = answerReads({}, "Metric");

    await expect(
      TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: [PROJECT_A],
        ...WINDOW,
      }),
    ).rejects.toThrow("ClickHouse could not be reached");
    expect(
      reads.map((read: TableRead) => {
        return read.table;
      }),
    ).toEqual(["Log", "Span", "Metric"]);
  });
});
