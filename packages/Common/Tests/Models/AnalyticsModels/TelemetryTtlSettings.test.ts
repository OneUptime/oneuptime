import { ClickhouseAppInstance } from "../../../Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import "../../Server/TestingUtils/Init";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import ChangeEvent from "../../../Models/AnalyticsModels/ChangeEvent";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import KubernetesCostAllocation from "../../../Models/AnalyticsModels/KubernetesCostAllocation";
import Log from "../../../Models/AnalyticsModels/Log";
import Metric from "../../../Models/AnalyticsModels/Metric";
import MetricItemAggMV1m from "../../../Models/AnalyticsModels/MetricItemAggMV1m";
import MetricItemAggMV1mByContainer from "../../../Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "../../../Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "../../../Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "../../../Models/AnalyticsModels/MetricItemAggMV1mByService";
import NetworkFlow from "../../../Models/AnalyticsModels/NetworkFlow";
import NetworkTrafficUsage from "../../../Models/AnalyticsModels/NetworkTrafficUsage";
import Profile from "../../../Models/AnalyticsModels/Profile";
import ProfileSample from "../../../Models/AnalyticsModels/ProfileSample";
import RumSession from "../../../Models/AnalyticsModels/RumSession";
import SecurityEvent from "../../../Models/AnalyticsModels/SecurityEvent";
import Span from "../../../Models/AnalyticsModels/Span";
import {
  RETENTION_TTL_ROUNDED_UP_TO_DAY,
  RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  fixedRetentionTtlRoundedUpToDay,
  retentionTtlRoundedUpToEventDay,
} from "../../../Types/AnalyticsDatabase/RetentionTtl";
import { NETWORK_FLOW_RETENTION_IN_DAYS } from "../../../Types/NetFlow/NetworkFlowRetention";
import fs from "fs";
import path from "path";

/*
 * ttl_only_drop_parts drops a part only once EVERY row in it has expired. The
 * partitions of these tables hold rows with different retentions side by
 * side: a metric partition holds telemetry rows (retention per service) next
 * to monitor rows (GlobalConfig.monitorMetricRetentionInDays), a log
 * partition holds severities whose retention a project can override one by
 * one (TelemetryRetentionConfig.logs.bySeverity), and a day of spans,
 * exceptions, profiles, security events, change events, session replays or
 * Kubernetes costs holds every project's rows, kept per service, per span
 * status (`traces.byStatus`), per application or per cluster. A month of
 * audit log entries holds every project's, kept 7 to 180 days, and a month
 * of the per-service, -host, -container and -cluster metric rollups every
 * service's. With the setting on, the longest-lived row keeps every other
 * row of its part on disk - that filled a production disk (logs and
 * metrics), pinned every tenant's spans to the longest trace retention on a
 * shared cluster (#12219), and kept a 7-day audit entry for the rest of its
 * month plus 180 days (#12222).
 *
 * Boot-time schema reconciliation is purely additive - it never issues
 * MODIFY SETTING - so what these models declare is what a fresh install lives
 * with for good, and an existing install is repaired by a data migration
 * (DropTtlOnlyDropPartsFromMixedRetentionTables,
 * UnpinDayPartitionsFromLongestRetention and
 * UnpinMonthPartitionsFromLongestRetention, tested with App), not by a
 * redeploy.
 *
 * What is pinned: none of them declares the setting, in the model or in the
 * CREATE TABLE generated from it, and each still expires rows by
 * retentionDate and keeps its insert dedup window. The fix must not be
 * "completed" by dropping the TTL itself.
 *
 * Row by row, `TTL retentionDate DELETE` rewrites a partition every
 * merge_with_ttl_timeout while its rows expire, so the TTL is rounded up to
 * the midnight after retentionDate (RetentionTtl): a day's rows of one
 * retention expire together. Where retentionDate counts from ingest, the
 * raw tables also line a row stamped ahead of the ingest clock up with its
 * partition's day. The minute rollups have no ingest time to line up by,
 * and where retentionDate counts from the time the table is partitioned on
 * (a session's start, a cost window's start, an audit entry's recording)
 * there is nothing to line up.
 *
 * And so that a new table cannot bring the problem back, every analytics
 * model that keeps ttl_only_drop_parts must expire by nothing but the time
 * it is partitioned on.
 */

type ModelType = { new (): AnalyticsBaseModel };

interface MixedRetentionTable {
  label: string;
  modelType: ModelType;
  tableName: string;
  ttl: string;
}

const MIXED_RETENTION_TABLES: Array<MixedRetentionTable> = [
  {
    label: "the raw metric table",
    modelType: Metric,
    tableName: "MetricItemV3",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the minute rollup of it",
    modelType: MetricItemAggMV1m,
    tableName: "MetricItemAggMV1m",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the log table",
    modelType: Log,
    tableName: "LogItemV3",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the span table",
    modelType: Span,
    tableName: "SpanItemV3",
    ttl: retentionTtlRoundedUpToEventDay("startTime"),
  },
  {
    label: "the exception table",
    modelType: ExceptionInstance,
    tableName: "ExceptionItemV3",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the profile table",
    modelType: Profile,
    tableName: "ProfileItemV3",
    ttl: retentionTtlRoundedUpToEventDay("startTime"),
  },
  {
    label: "the profile sample table",
    modelType: ProfileSample,
    tableName: "ProfileSampleItemV3",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the security event table",
    modelType: SecurityEvent,
    tableName: "SecurityEventItemV1",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the session replay header table",
    modelType: RumSession,
    tableName: "RumSessionV1",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the Kubernetes cost allocation table",
    modelType: KubernetesCostAllocation,
    tableName: "KubernetesCostAllocationV1",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the change event table",
    modelType: ChangeEvent,
    tableName: "ChangeEventV1",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  },
  {
    label: "the audit log",
    modelType: AuditLog,
    tableName: "AuditLogV2",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the per-service minute rollup of metrics",
    modelType: MetricItemAggMV1mByService,
    tableName: "MetricItemAggMV1mByService",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the per-host minute rollup of metrics",
    modelType: MetricItemAggMV1mByHostV2,
    tableName: "MetricItemAggMV1mByHostV2",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the per-Kubernetes-cluster minute rollup of metrics",
    modelType: MetricItemAggMV1mByK8sCluster,
    tableName: "MetricItemAggMV1mByK8sCluster",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
  {
    label: "the per-container minute rollup of metrics",
    modelType: MetricItemAggMV1mByContainer,
    tableName: "MetricItemAggMV1mByContainer",
    ttl: RETENTION_TTL_ROUNDED_UP_TO_DAY,
  },
];

/*
 * The tables partitioned by month (#12222). Their partition key cannot
 * change in place, so it stays; each retention a month holds expires a day
 * at a time instead, rounded on retentionDate alone: an audit entry's counts
 * from when it was recorded, and a rollup bucket's is the latest of its
 * rows'.
 */
const MONTH_PARTITIONED_TABLES: Array<{
  label: string;
  modelType: ModelType;
  partitionColumn: string;
}> = [
  { label: "the audit log", modelType: AuditLog, partitionColumn: "createdAt" },
  {
    label: "the per-service minute rollup of metrics",
    modelType: MetricItemAggMV1mByService,
    partitionColumn: "bucketTime",
  },
  {
    label: "the per-host minute rollup of metrics",
    modelType: MetricItemAggMV1mByHostV2,
    partitionColumn: "bucketTime",
  },
  {
    label: "the per-Kubernetes-cluster minute rollup of metrics",
    modelType: MetricItemAggMV1mByK8sCluster,
    partitionColumn: "bucketTime",
  },
  {
    label: "the per-container minute rollup of metrics",
    modelType: MetricItemAggMV1mByContainer,
    partitionColumn: "bucketTime",
  },
];

/*
 * The raw tables whose retentionDate counts from when the row was ingested
 * (`createdAt`), and the column each is partitioned on: their TTL lines a
 * row stamped ahead of the ingest clock up with that column's day.
 */
const INGEST_ANCHORED_TABLES: Array<{
  label: string;
  modelType: ModelType;
  eventTimeColumn: string;
}> = [
  { label: "the raw metric table", modelType: Metric, eventTimeColumn: "time" },
  { label: "the log table", modelType: Log, eventTimeColumn: "time" },
  { label: "the span table", modelType: Span, eventTimeColumn: "startTime" },
  {
    label: "the exception table",
    modelType: ExceptionInstance,
    eventTimeColumn: "time",
  },
  {
    label: "the profile table",
    modelType: Profile,
    eventTimeColumn: "startTime",
  },
  {
    label: "the profile sample table",
    modelType: ProfileSample,
    eventTimeColumn: "time",
  },
  {
    label: "the security event table",
    modelType: SecurityEvent,
    eventTimeColumn: "time",
  },
  {
    label: "the change event table",
    modelType: ChangeEvent,
    eventTimeColumn: "time",
  },
];

/*
 * The tables whose retentionDate counts from the time they are partitioned
 * on, so rounding retentionDate up lines a day's rows of one retention up
 * already: a session's start, a cost window's start.
 */
const PARTITION_ANCHORED_TABLES: Array<{
  label: string;
  modelType: ModelType;
  partitionColumn: string;
}> = [
  {
    label: "the session replay header table",
    modelType: RumSession,
    partitionColumn: "startTime",
  },
  {
    label: "the Kubernetes cost allocation table",
    modelType: KubernetesCostAllocation,
    partitionColumn: "windowStart",
  },
];

function createStatementFor(modelType: ModelType): string {
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: ClickhouseAppInstance,
    });

  const statement: Statement | string = generator.toTableCreateStatement();

  return typeof statement === "string" ? statement : statement.query;
}

describe("Telemetry tables whose partitions mix retentions", () => {
  describe.each(MIXED_RETENTION_TABLES)(
    "$label",
    ({ modelType, tableName, ttl }: MixedRetentionTable) => {
      test(`is ${tableName}, the table the clearing migration names`, () => {
        expect(new modelType().tableName).toBe(tableName);
      });

      test("does not declare ttl_only_drop_parts", () => {
        expect(new modelType().tableSettings).not.toContain(
          "ttl_only_drop_parts",
        );
      });

      test("still expires rows by retentionDate, rounded up to the day", () => {
        expect(new modelType().ttlExpression).toBe(ttl);
        expect(ttl).toMatch(
          /^toStartOfDay\(retentionDate\b.*\) \+ INTERVAL 1 DAY DELETE$/,
        );
      });

      test("keeps its insert dedup window", () => {
        expect(new modelType().tableSettings).toContain(
          "non_replicated_deduplication_window = 10000",
        );
      });

      test("is created with the TTL and the dedup window, and without the setting", () => {
        const createStatement: string = createStatementFor(modelType);

        expect(createStatement).not.toContain("ttl_only_drop_parts");
        expect(createStatement).toContain(`\nTTL ${ttl}`);

        /*
         * The local tables are ReplicatedMergeTree, so the model's
         * non-replicated window is rewritten to its replicated equivalent.
         */
        const settingsClause: RegExpMatchArray | null = createStatement.match(
          /\bSETTINGS ([^\n]+)\s*$/,
        );

        expect(settingsClause).not.toBeNull();
        expect(settingsClause![1]).toContain(
          "replicated_deduplication_window = 10000",
        );
        expect(settingsClause![1]).not.toContain(
          "non_replicated_deduplication_window",
        );
      });
    },
  );
});

describe("The rounded retention TTL", () => {
  test("rounds retentionDate up to the next midnight", () => {
    expect(RETENTION_TTL_ROUNDED_UP_TO_DAY).toBe(
      "toStartOfDay(retentionDate) + INTERVAL 1 DAY DELETE",
    );
  });

  test("on the raw tables, first shifts a row stamped ahead of its ingest time by that much, at most a day", () => {
    expect(RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY).toBe(
      "toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + INTERVAL 1 DAY DELETE",
    );
  });

  test("measures how far ahead a row is on the column its table is partitioned on", () => {
    expect(retentionTtlRoundedUpToEventDay("startTime")).toBe(
      "toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, startTime), 0), 86400))) + INTERVAL 1 DAY DELETE",
    );

    // The constant is the builder on `time`, so Log and Metric did not change.
    expect(retentionTtlRoundedUpToEventDay("time")).toBe(
      RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
    );
  });

  test.each([
    "",
    "start time",
    "time)",
    "time, 0), 86400))) + INTERVAL 1 DAY DELETE; DROP TABLE SpanItemV3 --",
    "1time",
  ])("takes nothing but a column name: %j", (column: string) => {
    expect(() => {
      return retentionTtlRoundedUpToEventDay(column);
    }).toThrow(/is not a column name/);
  });

  test.each(INGEST_ANCHORED_TABLES)(
    "$label has the createdAt, event time and retentionDate columns its TTL reads, and is partitioned on that event time",
    ({
      modelType,
      eventTimeColumn,
    }: {
      label: string;
      modelType: ModelType;
      eventTimeColumn: string;
    }) => {
      const model: AnalyticsBaseModel = new modelType();

      expect(model.getTableColumn("createdAt")).toBeTruthy();
      expect(model.getTableColumn(eventTimeColumn)).toBeTruthy();
      expect(model.getTableColumn("retentionDate")).toBeTruthy();
      // The shift lines a row up with this partition key's day.
      expect(model.partitionKey).toBe(`toYYYYMMDD(${eventTimeColumn})`);
      expect(model.ttlExpression).toBe(
        retentionTtlRoundedUpToEventDay(eventTimeColumn),
      );
    },
  );

  test.each(MONTH_PARTITIONED_TABLES)(
    "$label is still partitioned by month, and rounds retentionDate alone",
    ({
      modelType,
      partitionColumn,
    }: {
      label: string;
      modelType: ModelType;
      partitionColumn: string;
    }) => {
      const model: AnalyticsBaseModel = new modelType();

      expect(model.partitionKey).toBe(`toYYYYMM(${partitionColumn})`);
      expect(model.getTableColumn(partitionColumn)).toBeTruthy();
      expect(model.getTableColumn("retentionDate")).toBeTruthy();
      expect(model.ttlExpression).toBe(RETENTION_TTL_ROUNDED_UP_TO_DAY);
    },
  );

  test.each(PARTITION_ANCHORED_TABLES)(
    "$label counts retention from the time it is partitioned on, so it rounds retentionDate alone",
    ({
      modelType,
      partitionColumn,
    }: {
      label: string;
      modelType: ModelType;
      partitionColumn: string;
    }) => {
      const model: AnalyticsBaseModel = new modelType();

      expect(model.partitionKey).toBe(`toYYYYMMDD(${partitionColumn})`);
      expect(model.getTableColumn(partitionColumn)).toBeTruthy();
      expect(model.getTableColumn("retentionDate")).toBeTruthy();
      expect(model.ttlExpression).toBe(RETENTION_TTL_ROUNDED_UP_TO_DAY);
    },
  );
});

/*
 * The network tables keep every row a fixed number of days, which they used
 * to count to the second: a day's rows expired across a whole day, and
 * ClickHouse rewrote the day's partition six times while they did (#12224).
 * Rounded up to the first midnight after, a day of them goes as one part
 * drop. RoundTtlToDayOnNetworkTrafficTables (tested with App) gives the
 * same TTL to the tables an existing install already has.
 */
describe("The network tables' fixed TTL, rounded up to the day", () => {
  const FLOW_TTL: string =
    "toStartOfDay(toDateTime(ingestedAt) + INTERVAL 30 DAY + toIntervalSecond(least(greatest(dateDiff('second', ingestedAt, flowStartAt), 0), 86400))) + INTERVAL 1 DAY DELETE";

  const USAGE_TTL: string =
    "toStartOfDay(toDateTime(windowStartAt) + INTERVAL 31 DAY) + INTERVAL 1 DAY DELETE";

  test("counts a flow's days from when it arrived, and lines one stamped ahead of that up with the day it is partitioned on", () => {
    expect(
      fixedRetentionTtlRoundedUpToDay({
        keptFrom: "ingestedAt",
        days: 30,
        partitionedOn: "flowStartAt",
      }),
    ).toBe(FLOW_TTL);
  });

  test("rounds alone where rows are kept from the time they are partitioned on", () => {
    expect(
      fixedRetentionTtlRoundedUpToDay({
        keptFrom: "windowStartAt",
        days: 31,
        partitionedOn: "windowStartAt",
      }),
    ).toBe(USAGE_TTL);
  });

  test.each([
    "",
    "ingested at",
    "ingestedAt)",
    "ingestedAt) + INTERVAL 1 DAY DELETE; DROP TABLE NetworkFlowV1 --",
    "1ingestedAt",
  ])("takes nothing but column names: %j", (column: string) => {
    expect(() => {
      return fixedRetentionTtlRoundedUpToDay({
        keptFrom: column,
        days: 30,
        partitionedOn: "flowStartAt",
      });
    }).toThrow(/is not a column name/);

    expect(() => {
      return fixedRetentionTtlRoundedUpToDay({
        keptFrom: "ingestedAt",
        days: 30,
        partitionedOn: column,
      });
    }).toThrow(/is not a column name/);
  });

  test.each([0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY])(
    "takes nothing but a whole number of days: %p",
    (days: number) => {
      expect(() => {
        return fixedRetentionTtlRoundedUpToDay({
          keptFrom: "ingestedAt",
          days: days,
          partitionedOn: "flowStartAt",
        });
      }).toThrow(/is not a whole number of days/);
    },
  );

  test("the flow table keeps a flow NETWORK_FLOW_RETENTION_IN_DAYS from when it arrived, rounded up, and is partitioned on when it started", () => {
    const model: NetworkFlow = new NetworkFlow();

    expect(model.tableName).toBe("NetworkFlowV1");
    expect(NETWORK_FLOW_RETENTION_IN_DAYS).toBe(30);
    expect(model.ttlExpression).toBe(
      fixedRetentionTtlRoundedUpToDay({
        keptFrom: "ingestedAt",
        days: NETWORK_FLOW_RETENTION_IN_DAYS,
        partitionedOn: "flowStartAt",
      }),
    );
    expect(model.ttlExpression).toBe(FLOW_TTL);
    expect(model.partitionKey).toBe("toYYYYMMDD(flowStartAt)");
    expect(model.getTableColumn("ingestedAt")).toBeTruthy();
    expect(model.getTableColumn("flowStartAt")).toBeTruthy();
  });

  test("the traffic controllers report is kept 31 days from its window's start, rounded up, and is partitioned on it", () => {
    const model: NetworkTrafficUsage = new NetworkTrafficUsage();

    expect(model.tableName).toBe("NetworkTrafficUsageV1");
    expect(model.ttlExpression).toBe(USAGE_TTL);
    expect(model.partitionKey).toBe("toYYYYMMDD(windowStartAt)");
    expect(model.getTableColumn("windowStartAt")).toBeTruthy();
  });

  test("neither drops only whole parts: a flow part would wait for its last-arriving flow, and a usage partition expires at one instant anyway", () => {
    expect(new NetworkFlow().tableSettings).not.toContain(
      "ttl_only_drop_parts",
    );
    expect(new NetworkTrafficUsage().tableSettings || "").not.toContain(
      "ttl_only_drop_parts",
    );
  });

  test("the flow table keeps its insert dedup window", () => {
    expect(new NetworkFlow().tableSettings).toBe(
      "non_replicated_deduplication_window = 10000",
    );
  });

  test.each([
    { label: "the flow table", modelType: NetworkFlow, ttl: FLOW_TTL },
    {
      label: "the traffic controllers report",
      modelType: NetworkTrafficUsage,
      ttl: USAGE_TTL,
    },
  ])(
    "$label is created with the rounded TTL",
    ({
      modelType,
      ttl,
    }: {
      label: string;
      modelType: ModelType;
      ttl: string;
    }) => {
      const createStatement: string = createStatementFor(modelType);

      expect(createStatement).toContain(`\nTTL ${ttl}`);
      expect(createStatement).not.toContain("ttl_only_drop_parts");
    },
  );
});

/*
 * Every analytics model, read from the folder rather than a registry, so a
 * table added later is checked without anyone remembering to list it.
 */
function allAnalyticsModels(): Array<AnalyticsBaseModel> {
  const folder: string = path.join(
    __dirname,
    "..",
    "..",
    "..",
    "Models",
    "AnalyticsModels",
  );

  const models: Array<AnalyticsBaseModel> = [];

  for (const file of fs.readdirSync(folder).sort()) {
    if (!file.endsWith(".ts") || file === "Index.ts") {
      continue;
    }

    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const exported: { default?: unknown } = require(path.join(folder, file));
    const modelType: unknown = exported.default;

    if (
      typeof modelType === "function" &&
      modelType.prototype instanceof AnalyticsBaseModel
    ) {
      models.push(new (modelType as ModelType)());
    }
  }

  return models;
}

// The model's columns an expression reads.
function columnsReadBy(
  model: AnalyticsBaseModel,
  expression: string,
): Array<string> {
  const identifiers: Array<string> = expression.match(/[A-Za-z_]\w*/g) || [];

  return Array.from(new Set(identifiers)).filter((name: string): boolean => {
    return Boolean(model.getTableColumn(name));
  });
}

/*
 * The tables allowed to keep ttl_only_drop_parts with a TTL that reads more
 * than the time they are partitioned on, and why. Nothing else is: a table
 * like that keeps each partition until its longest-lived row expires.
 */
const SHARED_LIFETIME_TABLES: Record<string, string> = {
  /*
   * One retention for every row: GlobalConfig.monitorLogRetentionInDays,
   * stamped at the time the row is written, which is also its `time`.
   */
  MonitorLogV4: "one install-wide retention",
};

describe("No table keeps a partition for its longest-lived row", () => {
  const models: Array<AnalyticsBaseModel> = allAnalyticsModels();

  const dropsOnlyWholePartsSetting: RegExp = /\bttl_only_drop_parts\s*=\s*1\b/;

  const dropsOnlyWholeParts: Array<AnalyticsBaseModel> = models.filter(
    (model: AnalyticsBaseModel): boolean => {
      return dropsOnlyWholePartsSetting.test(model.tableSettings || "");
    },
  );

  test("finds every analytics model in the folder", () => {
    const tableNames: Array<string> = models.map(
      (model: AnalyticsBaseModel): string => {
        return model.tableName;
      },
    );

    for (const tableName of [
      "SpanItemV3",
      "LogItemV3",
      "MetricItemV3",
      "MonitorLogV4",
      "AuditLogV2",
      "RumSessionChunkV1",
      "CloudCostV1",
    ]) {
      expect(tableNames).toContain(tableName);
    }

    expect(dropsOnlyWholeParts.length).toBeGreaterThan(5);
  });

  test("a table that drops only whole parts expires by nothing but the time it is partitioned on", () => {
    const offenders: Array<string> = [];

    for (const model of dropsOnlyWholeParts) {
      if (SHARED_LIFETIME_TABLES[model.tableName]) {
        continue;
      }

      const ttlColumns: Array<string> = columnsReadBy(
        model,
        model.ttlExpression || "",
      );
      const partitionColumns: Array<string> = columnsReadBy(
        model,
        model.partitionKey,
      );

      expect(ttlColumns.length).toBeGreaterThan(0);

      for (const column of ttlColumns) {
        if (!partitionColumns.includes(column)) {
          offenders.push(
            `${model.tableName}: its TTL reads ${column}, its partitions are by ${model.partitionKey}`,
          );
        }
      }
    }

    expect(offenders).toEqual([]);
  });

  test("the tables it lets keep a TTL of their own still exist and still need it", () => {
    for (const tableName of Object.keys(SHARED_LIFETIME_TABLES)) {
      const model: AnalyticsBaseModel | undefined = dropsOnlyWholeParts.find(
        (candidate: AnalyticsBaseModel): boolean => {
          return candidate.tableName === tableName;
        },
      );

      expect({ tableName, dropsOnlyWholeParts: Boolean(model) }).toEqual({
        tableName,
        dropsOnlyWholeParts: true,
      });
      expect(model!.ttlExpression).toContain("retentionDate");
    }
  });

  test("tables partitioned by when their rows expire may drop only whole parts", () => {
    for (const tableName of [
      "RumSessionChunkV1",
      "MutableMetricItem",
      "ThreatIntelIndicatorItemV1",
    ]) {
      const model: AnalyticsBaseModel | undefined = dropsOnlyWholeParts.find(
        (candidate: AnalyticsBaseModel): boolean => {
          return candidate.tableName === tableName;
        },
      );

      expect({ tableName, found: Boolean(model) }).toEqual({
        tableName,
        found: true,
      });
      expect(model!.partitionKey).toContain("retentionDate");
      expect(columnsReadBy(model!, model!.ttlExpression || "")).toEqual([
        "retentionDate",
      ]);
    }
  });
});
