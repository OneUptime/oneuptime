import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import { MetricPointType } from "../../../Models/AnalyticsModels/Metric";
import MutableMetric from "../../../Models/AnalyticsModels/MutableMetric";
import Redis from "../../../Server/Infrastructure/Redis";
import AuditLogService from "../../../Server/Services/AuditLogService";
import LogService from "../../../Server/Services/LogService";
import MutableMetricService from "../../../Server/Services/MutableMetricService";
import SecurityDataArrivals from "../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import AuditLogAction from "../../../Types/AuditLog/AuditLogAction";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";

// The refusals below are deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * AN INSERT INTO A TABLE THE SECURITY PIPELINE READS STAMPS ITS PROJECTS
 * (#12148).
 *
 * The security crons line up only the projects with something new since
 * their turns read (SecurityDataArrivals). What is new is told by a stamp
 * each insert into the six tables they read leaves for its projects - once
 * ClickHouse has taken the rows, never before, and never for rows it
 * refused. ClickHouse is stubbed at the service: insertJsonRows' request,
 * and createMany's execute. The writer tier's posts are stamped by the
 * worker that posted them (TelemetryWriterClient.test.ts).
 */

const ROOT: DatabaseCommonInteractionProps = { isRoot: true };
const PROJECT_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

// The request insertJsonRows sends a body with (#12225), as both formats go.
type InsertBody = (rowCount: number, getBody: () => unknown) => Promise<void>;

// What happened, in order: "insert" when ClickHouse took the rows, "stamp" at each stamp.
let happened: Array<string>;
let recordRows: SpyInstance<typeof SecurityDataArrivals.recordRows>;
let recordProjects: SpyInstance<typeof SecurityDataArrivals.recordProjects>;

function stubInsert(service: unknown, refusal?: Error): void {
  jest
    .spyOn(service as { insertBody: InsertBody }, "insertBody")
    .mockImplementation(async (): Promise<void> => {
      if (refusal) {
        throw refusal;
      }

      happened.push("insert");
    });
}

function stubExecute(service: unknown, refusal?: Error): void {
  jest
    .spyOn(
      service as { execute: (statement: unknown) => Promise<unknown> },
      "execute",
    )
    .mockImplementation(async (): Promise<unknown> => {
      if (refusal) {
        throw refusal;
      }

      happened.push("insert");
      return { query_id: "stored" };
    });
}

function auditEntry(projectId: string): AuditLog {
  const entry: AuditLog = new AuditLog();

  entry.projectId = new ObjectID(projectId);
  entry.resourceType = "Incident";
  entry.resourceId = ObjectID.generate();
  entry.action = AuditLogAction.Update;
  entry.changes = [];
  entry.retentionDate = OneUptimeDate.addRemoveDurationInDays(
    OneUptimeDate.getCurrentDate(),
    30,
  );

  return entry;
}

function metric(projectId: string): MutableMetric {
  const now: Date = OneUptimeDate.getCurrentDate();
  const item: MutableMetric = new MutableMetric();

  item.projectId = new ObjectID(projectId);
  item.primaryEntityId = ObjectID.generate();
  item.primaryEntityType = ServiceType.Incident;
  item.name = "metric";
  item.metricPointId = "metric";
  item.value = 1;
  item.attributes = {};
  item.attributeKeys = [];
  item.time = now;
  item.timeUnixNano = OneUptimeDate.toUnixNano(now);
  item.metricPointType = MetricPointType.Sum;
  item.retentionDate = OneUptimeDate.addRemoveDurationInDays(now, 30);

  return item;
}

beforeEach(() => {
  happened = [];
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  recordRows = jest
    .spyOn(SecurityDataArrivals, "recordRows")
    .mockImplementation((): void => {
      happened.push("stamp");
    });
  recordProjects = jest
    .spyOn(SecurityDataArrivals, "recordProjects")
    .mockImplementation((): void => {
      happened.push("stamp");
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("insertJsonRows", () => {
  const ROWS: Array<JSONObject> = [
    { projectId: PROJECT_A, body: "one" },
    { projectId: PROJECT_B, body: "two" },
  ];

  test("stamps the rows' projects once ClickHouse has taken them", async () => {
    stubInsert(LogService);

    await LogService.insertJsonRows(ROWS);

    expect(happened).toEqual(["insert", "stamp"]);
    expect(recordRows).toHaveBeenCalledWith(AnalyticsTableName.Log, ROWS);
  });

  test("rows ClickHouse refused stamp nothing", async () => {
    const refusal: Error = new Error("TOO_MANY_PARTS");
    stubInsert(LogService, refusal);

    await expect(LogService.insertJsonRows(ROWS)).rejects.toBe(refusal);

    expect(recordRows).not.toHaveBeenCalled();
  });

  test("no rows: no insert, no stamp", async () => {
    stubInsert(LogService);

    await LogService.insertJsonRows([]);

    expect(happened).toEqual([]);
  });
});

describe("createMany", () => {
  test("stamps the created rows' projects once ClickHouse has taken them", async () => {
    stubExecute(AuditLogService);

    await AuditLogService.createMany({
      items: [auditEntry(PROJECT_A), auditEntry(PROJECT_B)],
      props: ROOT,
    });

    expect(happened).toEqual(["insert", "stamp"]);
    expect(recordProjects).toHaveBeenCalledWith(AnalyticsTableName.AuditLog, [
      PROJECT_A,
      PROJECT_B,
    ]);
  });

  test("rows ClickHouse refused stamp nothing", async () => {
    const refusal: Error = new Error("TOO_MANY_PARTS");
    stubExecute(AuditLogService, refusal);

    await expect(
      AuditLogService.createMany({
        items: [auditEntry(PROJECT_A)],
        props: ROOT,
      }),
    ).rejects.toBe(refusal);

    expect(recordProjects).not.toHaveBeenCalled();
  });

  test("a table the pipeline does not read, or Valkey down: nothing is gathered at all", async () => {
    stubExecute(MutableMetricService);

    await MutableMetricService.createMutableMetrics({
      metrics: [metric(PROJECT_A)],
    });

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    stubExecute(AuditLogService);

    await AuditLogService.createMany({
      items: [auditEntry(PROJECT_B)],
      props: ROOT,
    });

    expect(happened).toEqual(["insert", "insert"]);
    expect(recordProjects).not.toHaveBeenCalled();
  });
});
