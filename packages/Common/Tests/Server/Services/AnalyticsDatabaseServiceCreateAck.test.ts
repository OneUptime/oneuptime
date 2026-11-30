import { ClickhouseAppInstance } from "../../../Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  shouldWaitForAsyncInsert,
} from "../../../Server/Services/AnalyticsDatabaseService";
import AuditLogService from "../../../Server/Services/AuditLogService";
import MutableMetricService from "../../../Server/Services/MutableMetricService";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import { MetricPointType } from "../../../Models/AnalyticsModels/Metric";
import MutableMetric from "../../../Models/AnalyticsModels/MutableMetric";
import Route from "../../../Types/API/Route";
import AnalyticsTableEngine from "../../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn from "../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import AuditLogAction from "../../../Types/AuditLog/AuditLogAction";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../Types/Date";
import IncidentMetricType from "../../../Types/Incident/IncidentMetricType";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

// The refusals below are deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../Server/Utils/Logger");

/*
 * A CREATE RESOLVES ONCE CLICKHOUSE HAS STORED ITS ROWS (#11819).
 *
 * AnalyticsDatabaseService.create and createMany sent their INSERT with
 * wait_for_async_insert=0. ClickHouse acknowledged it once the rows were in
 * its async-insert buffer, and a flush it then refused (TOO_MANY_PARTS,
 * MEMORY_LIMIT_EXCEEDED), or a restart before it, lost rows whose create had
 * succeeded: audit log entries, incidents' and alerts' metrics, the rows the
 * REST API creates.
 *
 * The INSERT now follows the ack policy telemetry's inserts follow
 * (shouldWaitForAsyncInsert, TELEMETRY_WAIT_FOR_ASYNC_INSERT): it waits for
 * the write by default, so a create that resolves is stored and one
 * ClickHouse refuses fails, for its caller to handle. ClickHouse is stubbed
 * at the service's `execute`, which receives the INSERT.
 */

const ENV_KEY: string = "TELEMETRY_WAIT_FOR_ASYNC_INSERT";

const WAITING_SETTINGS: string =
  "SETTINGS async_insert=1, wait_for_async_insert=1, async_insert_busy_timeout_ms=200";
const FIRE_AND_FORGET_SETTINGS: string =
  "SETTINGS async_insert=1, wait_for_async_insert=0";

const ROOT: DatabaseCommonInteractionProps = { isRoot: true };

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

class AckModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: "CreateAckServiceTable",
      singularName: "Create Ack Row",
      pluralName: "Create Ack Rows",
      // The base model adds _id and createdAt.
      tableColumns: [
        new AnalyticsTableColumn({
          key: "label",
          title: "Label",
          description: "Label",
          required: true,
          type: TableColumnType.Text,
        }),
      ],
      crudApiPath: new Route("create-ack-service"),
      primaryKeys: ["_id"],
      sortKeys: ["_id"],
      partitionKey: "_id",
      tableEngine: AnalyticsTableEngine.MergeTree,
    });
  }

  // A create reads a required column through its property.
  public get label(): string | undefined {
    return this.getColumnValue("label") as string | undefined;
  }

  public set label(v: string | undefined) {
    this.setColumnValue("label", v);
  }
}

function row(label: string): AckModel {
  const item: AckModel = new AckModel();
  item.label = label;
  return item;
}

// What a write ClickHouse refuses at flush time looks like to the client.
function tooManyParts(): Error {
  return Object.assign(
    new Error(
      "Too many parts (3001 with average size of 1.00 KiB) in table 'oneuptime.CreateAckServiceTableLocal'. Merges are processing significantly slower than inserts",
    ),
    { code: "252", type: "TOO_MANY_PARTS" },
  );
}

type ExecuteSpy = SpyInstance<
  (statement: unknown, options?: unknown) => Promise<unknown>
>;

/*
 * Stubs ClickHouse at the service's execute: every INSERT sent is kept in
 * `sent`, and answered as ClickHouse would - stored, or refused.
 */
function stubClickhouse(
  service: unknown,
  sent: Array<string>,
  refusal?: Error,
): ExecuteSpy {
  return jest
    .spyOn(
      service as {
        execute: (statement: unknown, options?: unknown) => Promise<unknown>;
      },
      "execute",
    )
    .mockImplementation(async (statement: unknown): Promise<unknown> => {
      sent.push(String(statement));

      if (refusal) {
        throw refusal;
      }

      return { query_id: "stored" };
    }) as unknown as ExecuteSpy;
}

async function outcomeOf(run: () => Promise<unknown>): Promise<unknown> {
  try {
    await run();
  } catch (err) {
    return err;
  }

  return undefined;
}

let savedEnv: string | undefined;

beforeEach(() => {
  savedEnv = process.env[ENV_KEY];
  delete process.env[ENV_KEY];
});

afterEach(() => {
  if (savedEnv === undefined) {
    delete process.env[ENV_KEY];
  } else {
    process.env[ENV_KEY] = savedEnv;
  }

  jest.restoreAllMocks();
});

describe("an analytics create and ClickHouse's acknowledgement", () => {
  let service: AnalyticsDatabaseService<AckModel>;
  let sent: Array<string>;

  beforeEach(() => {
    service = new AnalyticsDatabaseService<AckModel>({
      modelType: AckModel,
      database: ClickhouseAppInstance,
    });
    sent = [];
  });

  test("a create is acknowledged only once ClickHouse has stored its rows", async () => {
    stubClickhouse(service, sent);

    const created: AckModel = await service.create({
      data: row("alpha"),
      props: ROOT,
    });

    expect(created.label).toBe("alpha");
    expect(sent).toHaveLength(1);
    expect(sent[0]).toContain(WAITING_SETTINGS);
    expect(sent[0]).not.toContain("wait_for_async_insert=0");
  });

  test("so is a createMany: one INSERT for the batch, which waits", async () => {
    stubClickhouse(service, sent);

    const created: Array<AckModel> = await service.createMany({
      items: [row("alpha"), row("beta"), row("gamma")],
      props: ROOT,
    });

    expect(created).toHaveLength(3);
    expect(sent).toHaveLength(1);
    expect(sent[0]).toContain(WAITING_SETTINGS);

    for (const label of ["alpha", "beta", "gamma"]) {
      expect(sent[0]).toContain(`'${label}'`);
    }
  });

  describe.each([
    { value: undefined, waits: true },
    { value: "", waits: true },
    { value: "true", waits: true },
    { value: "1", waits: true },
    { value: "TRUE", waits: true },
    { value: "yes", waits: true },
    { value: "not-a-flag", waits: true },
    { value: "false", waits: false },
    { value: "0", waits: false },
    { value: "FALSE", waits: false },
    { value: "False", waits: false },
    { value: " false ", waits: false },
  ])(
    "TELEMETRY_WAIT_FOR_ASYNC_INSERT=$value",
    (data: { value: string | undefined; waits: boolean }): void => {
      beforeEach(() => {
        if (data.value === undefined) {
          delete process.env[ENV_KEY];
        } else {
          process.env[ENV_KEY] = data.value;
        }
      });

      test(`a create ${data.waits ? "waits for its rows to be stored" : "is fire-and-forget"}, as the policy says`, async () => {
        stubClickhouse(service, sent);

        await service.create({ data: row("alpha"), props: ROOT });

        expect(shouldWaitForAsyncInsert()).toBe(data.waits);
        expect(sent).toHaveLength(1);
        expect(sent[0]).toContain(
          data.waits ? WAITING_SETTINGS : FIRE_AND_FORGET_SETTINGS,
        );
        expect(sent[0]).toContain("async_insert=1");
      });
    },
  );

  test("the policy is read at each create, not once for the process", async () => {
    stubClickhouse(service, sent);

    process.env[ENV_KEY] = "false";
    await service.create({ data: row("alpha"), props: ROOT });

    delete process.env[ENV_KEY];
    await service.create({ data: row("beta"), props: ROOT });

    process.env[ENV_KEY] = "0";
    await service.create({ data: row("gamma"), props: ROOT });

    expect(sent).toHaveLength(3);
    expect(sent[0]).toContain(FIRE_AND_FORGET_SETTINGS);
    expect(sent[1]).toContain(WAITING_SETTINGS);
    expect(sent[2]).toContain(FIRE_AND_FORGET_SETTINGS);
  });

  test("a write ClickHouse refuses fails the create that carried it", async () => {
    const refusal: Error = tooManyParts();
    stubClickhouse(service, sent, refusal);

    const outcome: unknown = await outcomeOf((): Promise<unknown> => {
      return service.create({ data: row("alpha"), props: ROOT });
    });

    expect(outcome).toBe(refusal);
    expect(sent).toHaveLength(1);
    expect(sent[0]).toContain(WAITING_SETTINGS);
  });

  test("and the createMany that carried it", async () => {
    const refusal: Error = tooManyParts();
    stubClickhouse(service, sent, refusal);

    const outcome: unknown = await outcomeOf((): Promise<unknown> => {
      return service.createMany({
        items: [row("alpha"), row("beta")],
        props: ROOT,
      });
    });

    expect(outcome).toBe(refusal);
    expect(sent).toHaveLength(1);
  });

  test("a refused create runs none of what follows a stored one, and is not retried here", async () => {
    const refusal: Error = tooManyParts();
    const execute: ExecuteSpy = stubClickhouse(service, sent, refusal);

    const onCreateSuccess: SpyInstance = jest.spyOn(
      service as unknown as { onCreateSuccess: () => Promise<unknown> },
      "onCreateSuccess",
    );
    const onCreateError: SpyInstance = jest.spyOn(
      service as unknown as { onCreateError: () => Promise<unknown> },
      "onCreateError",
    );

    await outcomeOf((): Promise<unknown> => {
      return service.create({ data: row("alpha"), props: ROOT });
    });

    expect(execute).toHaveBeenCalledTimes(1);
    expect(onCreateSuccess).not.toHaveBeenCalled();
    expect(onCreateError).toHaveBeenCalledTimes(1);
    expect(onCreateError).toHaveBeenCalledWith(refusal);
  });

  test("a stored create runs what follows it, once", async () => {
    stubClickhouse(service, sent);

    const onCreateSuccess: SpyInstance = jest.spyOn(
      service as unknown as { onCreateSuccess: () => Promise<unknown> },
      "onCreateSuccess",
    );

    await service.createMany({
      items: [row("alpha"), row("beta")],
      props: ROOT,
    });

    expect(onCreateSuccess).toHaveBeenCalledTimes(2);
  });

  test("fire-and-forget still reports what ClickHouse refuses as it is sent", async () => {
    process.env[ENV_KEY] = "false";
    const refusal: Error = Object.assign(
      new Error("Connection refused: ClickHouse is not reachable"),
      { code: "ECONNREFUSED" },
    );
    stubClickhouse(service, sent, refusal);

    const outcome: unknown = await outcomeOf((): Promise<unknown> => {
      return service.create({ data: row("alpha"), props: ROOT });
    });

    expect(outcome).toBe(refusal);
    expect(sent[0]).toContain(FIRE_AND_FORGET_SETTINGS);
  });
});

describe("the creates OneUptime makes itself", () => {
  let sent: Array<string>;

  beforeEach(() => {
    sent = [];
  });

  function incidentMetric(): MutableMetric {
    const now: Date = OneUptimeDate.getCurrentDate();
    const metric: MutableMetric = new MutableMetric();

    metric.projectId = PROJECT_ID;
    metric.primaryEntityId = INCIDENT_ID;
    metric.primaryEntityType = ServiceType.Incident;
    metric.name = IncidentMetricType.TimeToRootCausePosted;
    metric.metricPointId = IncidentMetricType.TimeToRootCausePosted;
    metric.value = 42;
    metric.attributes = { incidentId: INCIDENT_ID.toString() };
    metric.attributeKeys = ["incidentId"];
    metric.time = now;
    metric.timeUnixNano = OneUptimeDate.toUnixNano(now);
    metric.metricPointType = MetricPointType.Sum;
    metric.retentionDate = OneUptimeDate.addRemoveDurationInDays(now, 30);

    return metric;
  }

  function auditEntry(): AuditLog {
    const entry: AuditLog = new AuditLog();

    entry.projectId = PROJECT_ID;
    entry.resourceType = "Incident";
    entry.resourceId = INCIDENT_ID;
    entry.action = AuditLogAction.Update;
    entry.changes = [];
    entry.retentionDate = OneUptimeDate.addRemoveDurationInDays(
      OneUptimeDate.getCurrentDate(),
      30,
    );

    return entry;
  }

  test("an incident's or an alert's metrics are stored before the flow that wrote them goes on", async () => {
    stubClickhouse(MutableMetricService, sent);

    await MutableMetricService.createMutableMetrics({
      metrics: [incidentMetric()],
    });

    expect(sent).toHaveLength(1);
    expect(sent[0]).toContain("MutableMetricItem");
    expect(sent[0]).toContain(WAITING_SETTINGS);
  });

  test("a metric ClickHouse refuses reaches the flow that wrote it, which logs it, instead of vanishing", async () => {
    const refusal: Error = tooManyParts();
    stubClickhouse(MutableMetricService, sent, refusal);

    const outcome: unknown = await outcomeOf((): Promise<unknown> => {
      return MutableMetricService.createMutableMetrics({
        metrics: [incidentMetric()],
      });
    });

    expect(outcome).toBe(refusal);
  });

  test("an audit log entry is stored before the change it records is answered", async () => {
    stubClickhouse(AuditLogService, sent);

    await AuditLogService.createMany({
      items: [auditEntry(), auditEntry()],
      props: ROOT,
    });

    expect(sent).toHaveLength(1);
    expect(sent[0]).toContain("AuditLogV2");
    expect(sent[0]).toContain(WAITING_SETTINGS);
  });

  test("an audit log entry ClickHouse refuses fails its write, so the recorder logs it", async () => {
    const refusal: Error = tooManyParts();
    stubClickhouse(AuditLogService, sent, refusal);

    const outcome: unknown = await outcomeOf((): Promise<unknown> => {
      return AuditLogService.createMany({
        items: [auditEntry()],
        props: ROOT,
      });
    });

    expect(outcome).toBe(refusal);
  });

  test("turned off, they are fire-and-forget again", async () => {
    process.env[ENV_KEY] = "false";
    stubClickhouse(MutableMetricService, sent);
    stubClickhouse(AuditLogService, sent);

    await MutableMetricService.createMutableMetrics({
      metrics: [incidentMetric()],
    });
    await AuditLogService.createMany({ items: [auditEntry()], props: ROOT });

    expect(sent).toHaveLength(2);

    for (const statement of sent) {
      expect(statement).toContain(FIRE_AND_FORGET_SETTINGS);
    }
  });
});
