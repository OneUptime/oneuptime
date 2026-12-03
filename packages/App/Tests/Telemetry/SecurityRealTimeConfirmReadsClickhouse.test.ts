import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import DetectionRule from "Common/Models/DatabaseModels/DetectionRule";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import Queue, { QueueBulkJobInput } from "Common/Server/Infrastructure/Queue";
import { TelemetryServiceMetadata } from "Common/Server/Services/OpenTelemetryIngestService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { andRestrictions } from "Common/Server/Utils/SecurityEvent/DetectionRuleExceptions";
import { buildSecurityEventDbRow } from "Common/Server/Utils/SecurityEvent/SecurityEventRow";
import SigmaClickhouseCompiler from "Common/Server/Utils/SecurityEvent/Sigma/SigmaClickhouseCompiler";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import { DetectionRuleDefinition } from "Common/Types/SecurityEvent/SigmaCorrelation";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import SigmaRuleSetParser from "Common/Utils/SecurityEvent/Sigma/SigmaRuleSetParser";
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

/*
 * ------------------------------------------------------------------
 * A REAL-TIME CONFIRMATION'S READS, AGAINST A REAL CLICKHOUSE (#12268).
 *
 * A write's events that a real-time rule may match are confirmed a few
 * seconds later by a job: one count of whether they can all be read yet,
 * then the rule's own query over just those events, by id. The table is
 * sorted by when events happened and has no index of ids, so each read
 * scanned every row of the project in the time the write's events span -
 * seconds for live events, up to a month for a batch a shipper held back.
 * Both reads are now kept to the seconds the write arrived in (createdAt),
 * which the table's index of arrival seconds (idx_created_at) reads.
 *
 * This suite stores a month of a project's events, then a write of 500
 * events spread over the same month - one in ten of them a root sign-in a
 * rule fires on - screens the write as ingest does, and runs its job's
 * count and its rule's read on the server: each finds every one of the
 * write's events it should, and reads the write's rows, not the month's.
 * The parts are kept as the write left them (no merges), as a job a few
 * seconds after it finds them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL. From packages/App:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/SecurityRealTimeConfirmReadsClickhouse.test.ts
 *
 * The App Test workflow provides it; the guard at the bottom fails the run
 * there if it ever goes missing. The suite creates and drops only its own
 * uniquely named database.
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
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

import DetectionRuleService from "Common/Server/Services/DetectionRuleService";
import SecurityEventService, {
  DetectionMatchGroup,
} from "Common/Server/Services/SecurityEventService";
import DetectionRuleEvaluator, {
  DetectionRuleRealTimeRun,
} from "Common/Server/Utils/SecurityEvent/DetectionRuleEvaluator";
import RealTimeDetectionJob, {
  getRealTimeEventsCondition,
  readRealTimeJobData,
} from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob";
import RealTimeDetections, {
  RealTimeCandidate,
  RealTimeJobData,
} from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetections";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `security_real_time_confirm_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// A month of the project's events, stored before the write.
const EARLIER_EVENTS: number = 20000;
// The write: 500 events a shipper held back, spread over the same month.
const WRITE_EVENTS: number = 500;
// One in ten of the write's events is a root sign-in.
const ROOT_EVERY: number = 10;

const projectId: ObjectID = ObjectID.generate();
const ruleId: ObjectID = ObjectID.generate();

const SERVICE: TelemetryServiceMetadata = {
  serviceName: "Real-time confirmations",
  primaryEntityId: ObjectID.generate(),
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 400,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 400,
};

const ROOT_SIGN_IN: string = `title: Root sign-in
level: critical
detection:
  selection:
    principalUser: root
    statusName: Success
  condition: selection`;

function rootSignInRule(): DetectionRule {
  const rule: DetectionRule = new DetectionRule();
  rule._id = ruleId.toString();
  rule.projectId = projectId;
  rule.name = "Root sign-in";
  rule.sigmaRuleYaml = ROOT_SIGN_IN;
  rule.matchCountThreshold = 1;
  rule.isEnabled = true;
  rule.isRealTime = true;
  return rule;
}

// A sign-in, as ingest writes one: root's, or somebody else's.
function signIn(data: { time: Date; user: string }): JSONObject {
  return buildSecurityEventDbRow({
    normalized: {
      time: data.time,
      eventUid: ObjectID.generate().toString(),
      categoryUid: 3,
      categoryName: "Identity & Access Management",
      classUid: 3002,
      className: "Authentication",
      activityName: "Logon",
      severityId: 1,
      severityName: OcsfSeverity.Informational,
      statusName: "Success",
      message: `${data.user} signed in`,
      vendorName: "Fixture",
      productName: "Fixture",
      ruleId: "",
      ruleName: "",
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: data.user,
      principalHost: "",
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: "",
      targetIp: "",
      targetPort: 0,
      targetResource: "",
      observables: [],
      attributes: {},
    },
    projectId,
    serviceMetadata: SERVICE,
    retentionDays: 400,
  });
}

integration("a real-time confirmation's reads, against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: Partial<typeof SecurityEventService> | null = null;

  // The write, and the job the screen queued for it.
  let write: Array<JSONObject> = [];
  let job: RealTimeJobData;
  let monthStart: number = 0;

  async function readJson<T>(query: string): Promise<Array<T>> {
    const result: { json: () => Promise<unknown> } = await client.query({
      query,
      format: "JSONEachRow",
    });

    return (await result.json()) as Array<T>;
  }

  // How many rows the last finished query of this suite's that `text` names read.
  async function rowsReadBy(text: string, after: string): Promise<number> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const [row] = await readJson<{ read_rows: string }>(
      `SELECT read_rows FROM system.query_log WHERE type = 'QueryFinish' AND has(databases, '${database}') AND event_time_microseconds > toDateTime64('${after}', 6) AND position(query, '${text}') > 0 AND position(query, 'system.query_log') = 0 ORDER BY event_time_microseconds DESC LIMIT 1`,
    );

    return Number(row?.read_rows || -1);
  }

  async function serverTime(): Promise<string> {
    const [row] = await readJson<{ now: string }>(
      "SELECT toString(now64(6)) AS now",
    );

    return row!.now;
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database,
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    const model: SecurityEvent = new SecurityEvent();
    const generator: StatementGenerator<SecurityEvent> =
      new StatementGenerator<SecurityEvent>({
        modelType: SecurityEvent,
        database: clickhouse,
      });
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    // The model's columns and indexes, idx_created_at among them.
    expect(columns.query).toContain("INDEX idx_created_at createdAt TYPE set(");

    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });
    // The parts as each write left them, as a job a few seconds after it finds them.
    await client.command({
      query: `SYSTEM STOP MERGES ${database}.${model.tableName}`,
    });

    original = {
      database: SecurityEventService.database,
      databaseClient: SecurityEventService.databaseClient,
      ingestDatabase: SecurityEventService.ingestDatabase,
      ingestDatabaseClient: SecurityEventService.ingestDatabaseClient,
    };

    SecurityEventService.database = clickhouse;
    SecurityEventService.databaseClient = client;
    SecurityEventService.ingestDatabase = clickhouse;
    SecurityEventService.ingestDatabaseClient = client;

    const now: number = OneUptimeDate.getCurrentDate().getTime();
    monthStart = now - 30 * DAY;
    const monthEnd: number = now - HOUR;

    // A month of root's and others' sign-ins, that arrived two hours ago.
    const arrivedEarlier: string = OneUptimeDate.toClickhouseDateTime(
      new Date(now - 2 * HOUR),
    );
    const earlier: Array<JSONObject> = [];

    for (let index: number = 0; index < EARLIER_EVENTS; index++) {
      const row: JSONObject = signIn({
        time: new Date(
          monthStart +
            Math.floor(((monthEnd - monthStart) * index) / EARLIER_EVENTS),
        ),
        user: index % 2 === 0 ? "root" : "alice",
      });

      row["createdAt"] = arrivedEarlier;
      earlier.push(row);
    }

    await client.insert({
      table: `${database}.${model.tableName}`,
      values: earlier,
      format: "JSONEachRow",
    });

    // The write: a shipper's backlog over the same month, arriving now.
    write = [];

    for (let index: number = 0; index < WRITE_EVENTS; index++) {
      write.push(
        signIn({
          time: new Date(
            monthStart +
              Math.floor(((monthEnd - monthStart) * index) / WRITE_EVENTS) +
              7 * MINUTE,
          ),
          user: index % ROOT_EVERY === 0 ? "root" : "bob",
        }),
      );
    }

    await client.insert({
      table: `${database}.${model.tableName}`,
      values: write,
      format: "JSONEachRow",
    });

    // The screen, as ingest runs it on the write: the project's one real-time rule.
    const findBy: SpyInstance<typeof DetectionRuleService.findBy> = jest
      .spyOn(DetectionRuleService, "findBy")
      .mockResolvedValue([rootSignInRule()] as never);

    const queued: Array<JSONObject> = [];

    const addJobs: SpyInstance<typeof Queue.addJobs> = jest
      .spyOn(Queue, "addJobs")
      .mockImplementation(((
        _queue: unknown,
        jobs: Array<QueueBulkJobInput>,
      ) => {
        for (const queuedJob of jobs) {
          queued.push(queuedJob.data);
        }
        return Promise.resolve([]);
      }) as never);

    RealTimeDetections.clearCache();

    await expect(
      RealTimeDetections.screen({ projectId, rows: write }),
    ).resolves.toBe(1);

    job = readRealTimeJobData(queued[0])!;
    findBy.mockRestore();
    addJobs.mockRestore();
  });

  // The job reads its rule again; a confirmation's effects are not this suite's.
  let evaluateRealTime: SpyInstance<
    typeof DetectionRuleEvaluator.evaluateRealTime
  >;

  beforeEach(() => {
    jest
      .spyOn(DetectionRuleService, "findBy")
      .mockResolvedValue([rootSignInRule()] as never);
    evaluateRealTime = jest
      .spyOn(DetectionRuleEvaluator, "evaluateRealTime")
      .mockResolvedValue(null as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async (): Promise<void> => {
    jest.restoreAllMocks();
    RealTimeDetections.clearCache();

    if (original) {
      Object.assign(SecurityEventService, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }
  });

  test("the screen hands the job the write's root sign-ins, and the seconds the write arrived in", () => {
    expect(job.events).toHaveLength(WRITE_EVENTS / ROOT_EVERY);
    expect(job.rules).toEqual([
      {
        ruleId: ruleId.toString(),
        events: job.events.map((_event: RealTimeCandidate, place: number) => {
          return place;
        }),
      },
    ]);
    expect(job.arrival).toBeDefined();
    // Spread over the month, as the write's events happened.
    expect(
      new Date(job.events[job.events.length - 1]!.time).getTime() -
        new Date(job.events[0]!.time).getTime(),
    ).toBeGreaterThan(25 * DAY);
  });

  test("the job's count finds every one of the write's events, reading the write's rows and not the month's", async () => {
    const countReadable: SpyInstance<
      typeof RealTimeDetectionJob.countReadable
    > = jest.spyOn(RealTimeDetectionJob, "countReadable");

    const before: string = await serverTime();

    await RealTimeDetectionJob.evaluate(job);

    expect(countReadable).toHaveBeenCalledTimes(1);
    await expect(countReadable.mock.results[0]!.value).resolves.toBe(
      WRITE_EVENTS / ROOT_EVERY,
    );
    // Every event readable: no wait, and the rule confirms them.
    expect(evaluateRealTime).toHaveBeenCalledTimes(1);

    const bounded: number = await rowsReadBy("count() AS readable", before);

    // The same count by the events' ids and times alone, as before #12268.
    const unboundedFrom: string = await serverTime();
    const times: Array<number> = job.events.map(
      (candidate: RealTimeCandidate): number => {
        return new Date(candidate.time).getTime();
      },
    );

    await expect(
      RealTimeDetectionJob.countReadable({
        projectId,
        ids: job.events.map((candidate: RealTimeCandidate): string => {
          return candidate.id;
        }),
        startTime: new Date(Math.min(...times) - 1000),
        endTime: new Date(Math.max(...times) + 1000),
      }),
    ).resolves.toBe(WRITE_EVENTS / ROOT_EVERY);

    const unbounded: number = await rowsReadBy(
      "count() AS readable",
      unboundedFrom,
    );

    // The write's rows, of the month's 20,500: about 40 times fewer.
    expect(bounded).toBeGreaterThan(0);
    expect(bounded).toBeLessThanOrEqual(WRITE_EVENTS);
    expect(unbounded).toBeGreaterThanOrEqual(EARLIER_EVENTS * 0.9);
    expect(unbounded).toBeGreaterThan(bounded * 10);
  });

  test("the rule's own read finds each of the write's root sign-ins, none of the month's, in the write's rows", async () => {
    await RealTimeDetectionJob.evaluate(job);

    const run: DetectionRuleRealTimeRun = evaluateRealTime.mock
      .calls[0]![1] as DetectionRuleRealTimeRun;
    const definition: DetectionRuleDefinition =
      SigmaRuleSetParser.parse(ROOT_SIGN_IN);

    if (definition.kind !== "single") {
      throw new Error("expected a single rule");
    }

    // The read a real-time run of the rule makes: its condition, and the job's restriction.
    const read: (
      restrictTo: Statement,
    ) => Promise<Array<DetectionMatchGroup>> = (
      restrictTo: Statement,
    ): Promise<Array<DetectionMatchGroup>> => {
      return SecurityEventService.findDetectionMatches({
        projectId,
        startTime: run.startTime,
        endTime: run.endTime,
        whereFragment: andRestrictions(
          SigmaClickhouseCompiler.compile(definition.rule),
          restrictTo,
        )!,
        groupByExpression: null,
        distinctCountExpression: null,
        minMatchCount: 1,
        maxGroups: 10,
      });
    };

    const before: string = await serverTime();
    const groups: Array<DetectionMatchGroup> = await read(run.restrictTo!);

    expect(groups).toHaveLength(1);
    expect(Number(groups[0]!.matchCount)).toBe(WRITE_EVENTS / ROOT_EVERY);

    const bounded: number = await rowsReadBy("AS matchCount", before);

    // The same read by the events' ids alone, as before #12268.
    const unboundedFrom: string = await serverTime();
    const unboundedGroups: Array<DetectionMatchGroup> = await read(
      getRealTimeEventsCondition({
        ids: job.events.map((candidate: RealTimeCandidate): string => {
          return candidate.id;
        }),
      }),
    );

    expect(Number(unboundedGroups[0]!.matchCount)).toBe(
      WRITE_EVENTS / ROOT_EVERY,
    );

    const unbounded: number = await rowsReadBy("AS matchCount", unboundedFrom);

    expect(bounded).toBeGreaterThan(0);
    expect(bounded).toBeLessThanOrEqual(WRITE_EVENTS);
    expect(unbounded).toBeGreaterThanOrEqual(EARLIER_EVENTS * 0.9);
    expect(unbounded).toBeGreaterThan(bounded * 10);
  });

  test("the seconds the job names hold every one of its events, and none of the month's", async () => {
    const ids: string = job.events
      .map((candidate: RealTimeCandidate): string => {
        return `'${candidate.id}'`;
      })
      .join(", ");
    const [stamped] = await readJson<{ rows: string; jobRows: string }>(
      `SELECT count() AS rows, countIf(_id IN (${ids})) AS jobRows FROM ${database}.${new SecurityEvent().tableName} WHERE projectId = '${projectId.toString()}' AND createdAt >= toDateTime('${OneUptimeDate.toClickhouseDateTime(new Date(job.arrival!.startTime))}') AND createdAt <= toDateTime('${OneUptimeDate.toClickhouseDateTime(new Date(job.arrival!.endTime))}')`,
    );

    expect(Number(stamped!.jobRows)).toBe(WRITE_EVENTS / ROOT_EVERY);
    // The write's rows at most: none of the month's that arrived before it.
    expect(Number(stamped!.rows)).toBeLessThanOrEqual(WRITE_EVENTS);
    expect(monthStart).toBeGreaterThan(0);
  });
});

describe("Real-time confirmation reads ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
