import { describe, expect, test } from "@jest/globals";
import ObjectID from "../../../../Types/ObjectID";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import {
  OpenLineageRunEvent,
  OpenLineageRunState,
  readAttemptNumber,
  readOpenLineageEvent,
} from "../../../../Server/Utils/DataObservability/OpenLineageEvent";
import { ProjectCatalog } from "../../../../Server/Utils/DataObservability/OpenLineageIngest";
import {
  buildTraceJobRunsStatement,
  buildTraceJobTablesStatement,
  MAX_RUNS_PER_JOB,
  readTraceJobRun,
  toTraceJobEvents,
  TRACE_JOB_ATTRIBUTES,
  TraceJobRun,
  TraceJobTableRow,
} from "../../../../Server/Utils/DataObservability/TraceJobDiscovery";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { DATABASE_SYSTEM_ATTRIBUTES } from "../../../../Types/DatabaseServer/DatabaseTelemetryResolver";

/*
 * A CronJob or a function on a timer, found in its traces and recorded as a
 * pipeline: its runs, whether they failed, and the tables they touched.
 */

const NOW: Date = new Date(Date.UTC(2026, 10, 4, 12, 0, 0));

const CATALOG: ProjectCatalog = {
  stores: [
    {
      dataStoreId: "store",
      kind: DataStoreKind.PostgreSql,
      databaseName: "shop",
      serverAddress: "db",
    },
  ],
  assets: [
    {
      dataAssetId: "orders",
      dataStoreId: "store",
      schemaName: "public",
      name: "orders",
    },
    {
      dataAssetId: "customers",
      dataStoreId: "store",
      schemaName: "public",
      name: "customers",
    },
  ],
  storeNames: new Map(),
};

function run(overrides: Partial<TraceJobRun> = {}): TraceJobRun {
  return {
    jobNamespace: "kubernetes://prod/default",
    jobName: "nightly-export",
    runKey: "nightly-export-28394110",
    startedAt: new Date(NOW.getTime() - 20 * 60_000),
    endedAt: new Date(NOW.getTime() - 10 * 60_000),
    failedRootCount: 0,
    errorMessage: null,
    traceId: "abc",
    ...overrides,
  };
}

function tableRow(operation: string, collection: string): TraceJobTableRow {
  return {
    jobNamespace: "kubernetes://prod/default",
    jobName: "nightly-export",
    runKey: "nightly-export-28394110",
    serviceId: "service",
    dbSystem: "postgresql",
    dbNamespace: "shop",
    serverAddress: "db",
    collection,
    operation,
    callCount: 1,
    errorCount: 0,
    lastSeenAt: NOW,
  };
}

function eventTypes(events: Array<OpenLineageRunEvent>): Array<string> {
  return events.map((event: OpenLineageRunEvent) => {
    return event.eventType;
  });
}

describe("a run from its spans", () => {
  test("a run that has gone quiet started and ended", () => {
    const events: Array<OpenLineageRunEvent> = toTraceJobEvents({
      runs: [run()],
      tables: [],
      catalog: CATALOG,
      now: NOW,
    });

    expect(eventTypes(events)).toEqual([
      OpenLineageRunState.Start,
      OpenLineageRunState.Complete,
    ]);
    expect(events[1]?.eventTime).toEqual(run().endedAt);
    expect(events[0]?.traceId).toBe("abc");
  });

  test("a run still sending spans has only started", () => {
    expect(
      eventTypes(
        toTraceJobEvents({
          runs: [run({ endedAt: new Date(NOW.getTime() - 60_000) })],
          tables: [],
          catalog: CATALOG,
          now: NOW,
        }),
      ),
    ).toEqual([OpenLineageRunState.Start]);
  });

  test("a failure at the top of its trace fails it, and says why", () => {
    const events: Array<OpenLineageRunEvent> = toTraceJobEvents({
      runs: [run({ failedRootCount: 1, errorMessage: "out of memory" })],
      tables: [],
      catalog: CATALOG,
      now: NOW,
    });

    expect(events[1]?.eventType).toBe(OpenLineageRunState.Fail);
    expect(events[1]?.errorMessage).toBe("out of memory");
  });

  test("what it wrote and read are tables the project watches", () => {
    const events: Array<OpenLineageRunEvent> = toTraceJobEvents({
      runs: [run()],
      tables: [
        tableRow("INSERT", "public.orders"),
        tableRow("SELECT", "public.customers"),
        tableRow("SELECT", "public.not_watched"),
      ],
      catalog: CATALOG,
      now: NOW,
    });

    expect(events[0]?.outputDataAssetIds).toEqual(["orders"]);
    expect(events[0]?.inputDataAssetIds).toEqual(["customers"]);
  });

  test("a busy job keeps its latest runs", () => {
    const events: Array<OpenLineageRunEvent> = toTraceJobEvents({
      runs: Array.from({ length: MAX_RUNS_PER_JOB + 5 }).map(
        (_: unknown, index: number) => {
          return run({ runKey: `run-${index}` });
        },
      ),
      tables: [],
      catalog: CATALOG,
      now: NOW,
    });

    expect(
      new Set(
        events.map((event: OpenLineageRunEvent) => {
          return event.runId;
        }),
      ).size,
    ).toBe(MAX_RUNS_PER_JOB);
  });
});

describe("a row of the read", () => {
  test("reads ClickHouse's dates", () => {
    expect(
      readTraceJobRun({
        jobNamespace: "function://aws",
        jobName: "nightly",
        runKey: "invocation-1",
        startedAt: "2026-11-04 11:00:00.000000",
        endedAt: "2026-11-04 11:05:00.000000",
        failedRootCount: "2",
        errorMessage: "boom",
        traceId: "abc",
      }),
    ).toEqual({
      jobNamespace: "function://aws",
      jobName: "nightly",
      runKey: "invocation-1",
      startedAt: new Date(Date.UTC(2026, 10, 4, 11, 0, 0)),
      endedAt: new Date(Date.UTC(2026, 10, 4, 11, 5, 0)),
      failedRootCount: 2,
      errorMessage: "boom",
      traceId: "abc",
    });
  });

  test("no job, or a name too long to be one, is no run", () => {
    expect(
      readTraceJobRun({
        jobName: "",
        runKey: "a",
        startedAt: "x",
        endedAt: "y",
      }),
    ).toBeNull();
    expect(
      readTraceJobRun({
        jobName: "a",
        runKey: "r".repeat(101),
        startedAt: "2026-11-04 11:00:00.000000",
        endedAt: "2026-11-04 11:05:00.000000",
      }),
    ).toBeNull();
  });
});

describe("the reads", () => {
  const window: { projectId: ObjectID; since: Date; until: Date } = {
    projectId: new ObjectID("7f9c24e8-3b12-4fef-91e2-111111111111"),
    since: new Date(NOW.getTime() - 30 * 60_000),
    until: NOW,
  };

  test("a function behind HTTP is a service, not a job", () => {
    expect(buildTraceJobRunsStatement(window).query).toContain(
      "attributes['faas.trigger'] IN ('timer', 'datasource')",
    );
  });

  test("a CronJob's run is its Kubernetes Job", () => {
    expect(buildTraceJobRunsStatement(window).query).toContain(
      "attributes['resource.k8s.job.name'] != '', attributes['resource.k8s.job.name']",
    );
  });

  test("tables come from its client spans", () => {
    const query: string = buildTraceJobTablesStatement(window).query;

    expect(query).toContain("dbSystem != ''");
    expect(query).toContain("kind = ");
  });

  /*
   * #12348: the reads took every span of the project in the window and
   * decoded the attribute map of each, to keep the few of a job. Only a span
   * holding one of the attributes that name a job can be part of one, so
   * the index over the attribute keys skips the granules holding none.
   */
  test("only spans that name a job are read, asked for by key", () => {
    for (const statement of [
      buildTraceJobRunsStatement(window),
      buildTraceJobTablesStatement(window),
    ]) {
      const inner: string = innerReadOf(statement.query);
      const keys: Array<unknown> = keysAskedFor(statement);

      expect(inner).toContain("indexHint(hasAny(attributeKeys, {p");
      expect(keys).toContainEqual([...TRACE_JOB_ATTRIBUTES]);
    }
  });

  test("every attribute that names a job is one the read asks for", () => {
    const jobAttributes: Array<string> = Array.from(
      buildTraceJobRunsStatement(window)
        .query.split(" AS jobName")[0]!
        .matchAll(/attributes\['([^']+)'\] != ''/g),
      (found: RegExpMatchArray): string => {
        return found[1]!;
      },
    );

    expect(new Set(jobAttributes)).toEqual(new Set(TRACE_JOB_ATTRIBUTES));
  });

  test("a job's tables are read only from its calls that name a database", () => {
    const statement: Statement = buildTraceJobTablesStatement(window);

    expect(keysAskedFor(statement)).toContainEqual([
      ...DATABASE_SYSTEM_ATTRIBUTES,
    ]);
    // The runs need no database: a job that touches none still ran.
    expect(keysAskedFor(buildTraceJobRunsStatement(window))).not.toContainEqual(
      [...DATABASE_SYSTEM_ATTRIBUTES],
    );
  });
});

// The read of the spans themselves, inside the grouping.
function innerReadOf(query: string): string {
  return query.slice(query.indexOf("FROM ("));
}

// The key lists the statement's index hints name.
function keysAskedFor(statement: Statement): Array<unknown> {
  return Array.from(
    statement.query.matchAll(
      /indexHint\(hasAny\(attributeKeys, \{(p\d+):Array\(String\)\}\)\)/g,
    ),
    (found: RegExpMatchArray): unknown => {
      return statement.query_params[found[1]!];
    },
  );
}

describe("which try a run is", () => {
  test("Airflow's provider says", () => {
    expect(
      readAttemptNumber({ airflow: { taskInstance: { try_number: 3 } } }),
    ).toBe(3);
  });

  test("anything else says nothing", () => {
    expect(readAttemptNumber(null)).toBeNull();
    expect(readAttemptNumber({ airflow: {} })).toBeNull();
    expect(
      readAttemptNumber({ airflow: { taskInstance: { try_number: "x" } } }),
    ).toBeNull();
  });

  test("it comes through with the event", () => {
    expect(
      readOpenLineageEvent(
        {
          eventType: "FAIL",
          eventTime: "2026-11-04T11:00:00Z",
          job: { namespace: "airflow", name: "dag.task" },
          run: {
            runId: "7f9c24e8-3b12-4fef-91e2-111111111111",
            facets: { airflow: { taskInstance: { try_number: 2 } } },
          },
        },
        NOW,
      )?.attemptNumber,
    ).toBe(2);
  });
});
