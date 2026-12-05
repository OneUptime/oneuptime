import LogService from "../../../Server/Services/LogService";
import SpanService from "../../../Server/Services/SpanService";
import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import TelemetryRulePreviewService from "../../../Server/Services/TelemetryRulePreviewService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { TelemetryReadScope } from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import { JSONObject } from "../../../Types/JSON";
import LogSeverity from "../../../Types/Log/LogSeverity";
import { MonitorStepExceptionMonitorUtil } from "../../../Types/Monitor/MonitorStepExceptionMonitor";
import { MonitorStepLogMonitorUtil } from "../../../Types/Monitor/MonitorStepLogMonitor";
import { MonitorStepTraceMonitorUtil } from "../../../Types/Monitor/MonitorStepTraceMonitor";
import { TelemetryRulePreviewAnswer } from "../../../Types/Monitor/TelemetryRulePreview";
import ObjectID from "../../../Types/ObjectID";
import BadDataException from "../../../Types/Exception/BadDataException";
import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { WINDOW_FINGERPRINT_LIST_LIMIT } from "../../../Server/Utils/Monitor/ExceptionMonitorExclusion";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * The counts a telemetry rule's preview draws come from the monitor's own
 * query (the one its check runs), with the preview's range in place of the
 * check's window, narrowed to what the reader may read, and counted per
 * window in one ClickHouse read that stops at the interactive time limit.
 * The windows are counted from the range's start, so the newest ends at
 * now - the count the monitor's next check makes - and a service's first
 * logs, younger than one window, are counted (#7470). The statements are
 * captured here instead of run.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0b000000-0000-4000-8000-000000000001",
);
const SERVICE_A: string = "0b000000-0000-4000-8000-0000000000a1";
const SERVICE_B: string = "0b000000-0000-4000-8000-0000000000b1";
const NOW: Date = new Date("2026-10-27T12:07:31.000Z");

const PROJECT_WIDE: TelemetryReadScope = { readableIds: null, blockedIds: [] };

// A window's start as ClickHouse answers it: whole seconds since the epoch.
function epochSeconds(iso: string): string {
  return String(new Date(iso).getTime() / 1000);
}
const ONLY_SERVICE_A: TelemetryReadScope = {
  readableIds: [SERVICE_A],
  blockedIds: [],
};

function captureStatements(
  service: { executeQuery: (statement: Statement) => Promise<Results> },
  rows: Array<JSONObject>,
): Array<Statement> {
  const captured: Array<Statement> = [];

  jest.spyOn(service as never, "executeQuery").mockImplementation(((
    statement: Statement,
  ): Promise<Results> => {
    captured.push(statement);

    return Promise.resolve({
      json: (): Promise<unknown> => {
        return Promise.resolve({ data: rows });
      },
    } as unknown as Results);
  }) as never);

  return captured;
}

// The statement with its parameters written in.
function inline(statement: Statement): string {
  let text: string = statement.query;
  const params: Record<string, unknown> = statement.query_params as Record<
    string,
    unknown
  >;

  for (const key of Object.keys(params).sort((a: string, b: string) => {
    return b.length - a.length;
  })) {
    const value: unknown = params[key];
    const written: string = Array.isArray(value)
      ? `[${value.map(String).join(",")}]`
      : String(value);

    text = text
      .split(`{${key}:Identifier}`)
      .join(`\`${written}\``)
      .split(`{${key}:`)
      .map((part: string, index: number): string => {
        if (index === 0) {
          return part;
        }

        return written + part.slice(part.indexOf("}") + 1);
      })
      .join("");
  }

  return text.replace(/\s+/g, " ");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("A Logs rule's preview", () => {
  test("counts the monitor's logs per window of its length, over the preview's range", async () => {
    const captured: Array<Statement> = captureStatements(LogService as never, [
      {
        windowStart: epochSeconds("2026-10-27T11:57:31.000Z"),
        windowCount: "17",
      },
      { windowStart: epochSeconds("2026-10-27T12:02:31.000Z"), windowCount: 4 },
    ]);

    const answer: TelemetryRulePreviewAnswer =
      await TelemetryRulePreviewService.previewLogs({
        projectId: PROJECT_ID,
        logMonitor: {
          ...MonitorStepLogMonitorUtil.getDefault(),
          body: "payment declined",
          severityTexts: [LogSeverity.Error, LogSeverity.Fatal],
          telemetryServiceIds: [new ObjectID(SERVICE_A)],
          lastXSecondsOfLogs: 300,
        },
        scope: PROJECT_WIDE,
        now: NOW,
      });

    expect(answer.windowInSeconds).toBe(300);
    // Twelve hours of five-minute windows, the newest ending at now.
    expect(answer.startTime).toBe("2026-10-27T00:07:31.000Z");
    expect(answer.endTime).toBe("2026-10-27T12:07:31.000Z");
    expect(answer.buckets).toEqual([
      { time: "2026-10-27T11:57:31.000Z", value: 17 },
      { time: "2026-10-27T12:02:31.000Z", value: 4 },
    ]);

    expect(captured).toHaveLength(1);
    const sql: string = inline(captured[0]!);

    // Each window counted from the range's start, in whole seconds.
    const startSeconds: string = epochSeconds("2026-10-27T00:07:31.000Z");
    expect(sql).toContain(
      `intDiv(toUnixTimestamp(\`time\`) - ${startSeconds}, 300) * 300 + ${startSeconds} AS windowStart`,
    );
    expect(sql).not.toContain("toStartOfInterval");
    expect(sql).toContain("count() AS windowCount");
    expect(sql).toContain("GROUP BY windowStart ORDER BY windowStart ASC");
    expect(sql).toContain(PROJECT_ID.toString());
    expect(sql).toContain(SERVICE_A);
    expect(sql).toContain("payment declined");
    expect(sql).toContain("Error");
    expect(sql).toContain("Fatal");
    // The read stops with an error at the time limit: never a partial count.
    expect(sql).toContain("max_execution_time = 45");
    expect(sql).toContain("timeout_overflow_mode = 'throw'");
    expect(sql).toContain("retentionDate >= now()");
  });

  test("reads only the services the reader may read", async () => {
    const captured: Array<Statement> = captureStatements(
      LogService as never,
      [],
    );

    await TelemetryRulePreviewService.previewLogs({
      projectId: PROJECT_ID,
      logMonitor: {
        ...MonitorStepLogMonitorUtil.getDefault(),
        telemetryServiceIds: [new ObjectID(SERVICE_A), new ObjectID(SERVICE_B)],
      },
      scope: ONLY_SERVICE_A,
      now: NOW,
    });

    const sql: string = inline(captured[0]!);
    expect(sql).toContain(SERVICE_A);
    expect(sql).not.toContain(SERVICE_B);
  });

  test("a monitor that names no service reads, for a scoped reader, their services alone", async () => {
    const captured: Array<Statement> = captureStatements(
      LogService as never,
      [],
    );

    await TelemetryRulePreviewService.previewLogs({
      projectId: PROJECT_ID,
      logMonitor: MonitorStepLogMonitorUtil.getDefault(),
      scope: ONLY_SERVICE_A,
      now: NOW,
    });

    expect(inline(captured[0]!)).toContain(SERVICE_A);
  });
});

describe("A Traces rule's preview", () => {
  test("counts spans by when they started, with the monitor's name and status filters", async () => {
    const captured: Array<Statement> = captureStatements(SpanService as never, [
      { windowStart: epochSeconds("2026-10-27T12:06:31.000Z"), windowCount: 9 },
    ]);

    const answer: TelemetryRulePreviewAnswer =
      await TelemetryRulePreviewService.previewSpans({
        projectId: PROJECT_ID,
        traceMonitor: {
          ...MonitorStepTraceMonitorUtil.getDefault(),
          spanName: "POST /api/checkout",
          spanStatuses: [SpanStatus.Error],
          lastXSecondsOfSpans: 60,
        },
        scope: PROJECT_WIDE,
        now: NOW,
      });

    expect(answer.windowInSeconds).toBe(60);
    expect(answer.endTime).toBe("2026-10-27T12:07:31.000Z");
    expect(answer.buckets).toEqual([
      { time: "2026-10-27T12:06:31.000Z", value: 9 },
    ]);

    const sql: string = inline(captured[0]!);
    expect(sql).toContain("intDiv(toUnixTimestamp(`startTime`) - ");
    expect(sql).toContain(", 60) * 60 + ");
    expect(sql).toContain("POST /api/checkout");
    expect(sql).toContain("timeout_overflow_mode = 'throw'");
  });

  /*
   * A Slow Cold Start recommendation (#9589) counts the AppStart spans of
   * 5 seconds or more: the preview counts what the check will, so its
   * chart says how often that rule would have alerted.
   */
  test("counts only the spans that took at least the monitor's duration floor", async () => {
    const captured: Array<Statement> = captureStatements(SpanService as never, [
      { windowStart: epochSeconds("2026-10-27T11:52:31.000Z"), windowCount: 2 },
    ]);

    // As the route reads it: the step's JSON, as the form sends it.
    await TelemetryRulePreviewService.previewSpans({
      projectId: PROJECT_ID,
      traceMonitor: MonitorStepTraceMonitorUtil.fromJSON(
        MonitorStepTraceMonitorUtil.toJSON({
          ...MonitorStepTraceMonitorUtil.getDefault(),
          spanName: "AppStart",
          attributes: { "start.type": "cold" },
          minimumDurationInMs: 5000,
          lastXSecondsOfSpans: 900,
        }),
      ),
      scope: PROJECT_WIDE,
      now: NOW,
    });

    const sql: string = inline(captured[0]!);
    expect(sql).toContain("AppStart");
    expect(sql).toMatch(/`durationUnixNano` >= 5000000000\b/);
  });

  test("a monitor with no duration floor counts spans of any duration", async () => {
    const captured: Array<Statement> = captureStatements(SpanService as never, [
      { windowStart: epochSeconds("2026-10-27T12:06:31.000Z"), windowCount: 1 },
    ]);

    await TelemetryRulePreviewService.previewSpans({
      projectId: PROJECT_ID,
      traceMonitor: {
        ...MonitorStepTraceMonitorUtil.getDefault(),
        spanName: "AppStart",
        lastXSecondsOfSpans: 60,
      },
      scope: PROJECT_WIDE,
      now: NOW,
    });

    expect(inline(captured[0]!)).not.toContain("durationUnixNano");
  });
});

// The statements of reads streamed row by row, each answering with `rows`.
function captureStreamedStatements(
  service: {
    readRowsAsTheyArrive: (data: {
      statement: Statement | string;
      onRow: (row: JSONObject) => void;
    }) => Promise<unknown>;
  },
  rows: Array<JSONObject>,
): Array<Statement> {
  const captured: Array<Statement> = [];

  jest
    .spyOn(service as never, "readRowsAsTheyArrive")
    .mockImplementation(((data: {
      statement: Statement;
      onRow: (row: JSONObject) => void;
    }): Promise<unknown> => {
      captured.push(data.statement);

      for (const row of rows) {
        data.onRow(row);
      }

      return Promise.resolve({ columns: [], rowCount: rows.length });
    }) as never);

  return captured;
}

/*
 * #12264: the resolved and archived exceptions a monitor leaves out are
 * never sent with the read - a project with ~1,800 of them made the read
 * longer than ClickHouse takes a parameter (128 KiB) and failed. The range
 * is counted per window and fingerprint, and they are left out of each
 * window's sum.
 */
describe("An Exceptions rule's preview", () => {
  const exceptionMonitor: ReturnType<
    typeof MonitorStepExceptionMonitorUtil.getDefault
  > = {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    exceptionTypes: ["TypeError"],
    environments: ["production"],
    lastXSecondsOfExceptions: 300,
  };

  test("leaves out resolved and archived exceptions, as the check does, without sending them", async () => {
    const counted: Array<Statement> = captureStatements(
      ExceptionInstanceService as never,
      [],
    );
    const streamed: Array<Statement> = captureStreamedStatements(
      ExceptionInstanceService as never,
      [
        {
          windowStart: epochSeconds("2026-10-27T11:52:31.000Z"),
          countedValue: "fingerprint-open-a",
          windowCount: "3",
        },
        {
          windowStart: epochSeconds("2026-10-27T11:52:31.000Z"),
          countedValue: "fingerprint-resolved-1",
          windowCount: "5",
        },
        // Only left-out exceptions in this window: it counts none.
        {
          windowStart: epochSeconds("2026-10-27T11:57:31.000Z"),
          countedValue: "fingerprint-archived-2",
          windowCount: "4",
        },
        {
          windowStart: epochSeconds("2026-10-27T12:02:31.000Z"),
          countedValue: "fingerprint-open-b",
          windowCount: "2",
        },
        {
          windowStart: epochSeconds("2026-10-27T12:02:31.000Z"),
          countedValue: "fingerprint-open-a",
          windowCount: "1",
        },
      ],
    );
    const lookup: jest.SpiedFunction<
      typeof TelemetryExceptionService.getResolvedOrArchivedFingerprints
    > = jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockResolvedValue(["fingerprint-resolved-1", "fingerprint-archived-2"]);

    const answer: TelemetryRulePreviewAnswer =
      await TelemetryRulePreviewService.previewExceptions({
        projectId: PROJECT_ID,
        exceptionMonitor,
        scope: PROJECT_WIDE,
        now: NOW,
      });

    expect(lookup).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        resolved: true,
        archived: true,
      }),
    );

    expect(
      answer.buckets.map((bucket: { time: string; value: number }) => {
        return [new Date(bucket.time).toISOString(), bucket.value];
      }),
    ).toEqual([
      ["2026-10-27T11:52:31.000Z", 3],
      ["2026-10-27T12:02:31.000Z", 3],
    ]);

    // One read, per window and fingerprint; no count per window besides it.
    expect(counted).toHaveLength(0);
    expect(streamed).toHaveLength(1);

    const sql: string = inline(streamed[0]!);
    expect(sql).toContain("intDiv(toUnixTimestamp(`time`) - ");
    expect(sql).toContain(", 300) * 300 + ");
    expect(sql).toContain("`fingerprint` AS countedValue");
    expect(sql).toContain("GROUP BY windowStart, countedValue");
    expect(sql).toContain("TypeError");
    expect(sql).toContain("production");
    // Nothing left out is sent.
    expect(sql).not.toContain("fingerprint-resolved-1");
    expect(sql).not.toContain("fingerprint-archived-2");
    expect(sql).not.toContain("NOT IN");
  });

  test("a project of thousands of resolved exceptions sends none of them", async () => {
    const streamed: Array<Statement> = captureStreamedStatements(
      ExceptionInstanceService as never,
      [],
    );
    const resolved: Array<string> = Array.from(
      { length: 6000 },
      (_value: unknown, index: number): string => {
        return `${String(index).padStart(8, "0")}${"f".repeat(56)}`;
      },
    );

    jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockResolvedValue(resolved);

    await TelemetryRulePreviewService.previewExceptions({
      projectId: PROJECT_ID,
      exceptionMonitor,
      scope: PROJECT_WIDE,
      now: NOW,
    });

    const statement: Statement = streamed[0]!;
    const parameters: string = JSON.stringify(statement.query_params);

    expect(statement.query).not.toContain("NOT IN");
    expect(parameters).not.toContain(resolved[0]!);
    expect(parameters.length).toBeLessThan(4096);
  });

  test("a monitor that counts resolved and archived exceptions looks none up, and counts per window as the logs do", async () => {
    const counted: Array<Statement> = captureStatements(
      ExceptionInstanceService as never,
      [
        {
          windowStart: epochSeconds("2026-10-27T12:02:31.000Z"),
          windowCount: "7",
        },
      ],
    );
    const streamed: Array<Statement> = captureStreamedStatements(
      ExceptionInstanceService as never,
      [],
    );
    const lookup: jest.SpiedFunction<
      typeof TelemetryExceptionService.getResolvedOrArchivedFingerprints
    > = jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockResolvedValue([]);

    const answer: TelemetryRulePreviewAnswer =
      await TelemetryRulePreviewService.previewExceptions({
        projectId: PROJECT_ID,
        exceptionMonitor: {
          ...exceptionMonitor,
          includeResolved: true,
          includeArchived: true,
        },
        scope: PROJECT_WIDE,
        now: NOW,
      });

    expect(lookup).not.toHaveBeenCalled();
    expect(streamed).toHaveLength(0);
    expect(counted).toHaveLength(1);
    expect(inline(counted[0]!)).toContain(
      "GROUP BY windowStart ORDER BY windowStart ASC",
    );
    expect(
      answer.buckets.map((bucket: { value: number }) => {
        return bucket.value;
      }),
    ).toEqual([7]);
  });

  test("a project with no resolved or archived exception counts per window as it always did", async () => {
    const counted: Array<Statement> = captureStatements(
      ExceptionInstanceService as never,
      [],
    );
    const streamed: Array<Statement> = captureStreamedStatements(
      ExceptionInstanceService as never,
      [],
    );

    jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockResolvedValue([]);

    await TelemetryRulePreviewService.previewExceptions({
      projectId: PROJECT_ID,
      exceptionMonitor,
      scope: PROJECT_WIDE,
      now: NOW,
    });

    expect(streamed).toHaveLength(0);
    expect(counted).toHaveLength(1);
    expect(inline(counted[0]!)).not.toContain("countedValue");
  });
});

/*
 * #12661: the list under the Exceptions monitor form's "Matching
 * exceptions" leaves out what the monitor does not count on the server.
 * The form sent the fingerprints of the resolved and archived exceptions
 * in the list's query, up to 5,000, and past about 1,800 ClickHouse
 * refused the read. The page's occurrences are counted per fingerprint,
 * and the page is read naming at most WINDOW_FINGERPRINT_LIST_LIMIT.
 */
describe("The Exceptions monitor form's list of matching exceptions", () => {
  const OTHER_PROJECT_ID: ObjectID = new ObjectID(
    "0b000000-0000-4000-8000-0000000000ff",
  );

  const exceptionMonitor: ReturnType<
    typeof MonitorStepExceptionMonitorUtil.getDefault
  > = {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    exceptionTypes: ["TypeError"],
    lastXSecondsOfExceptions: 300,
  };

  const page: Array<ExceptionInstance> = [new ExceptionInstance()];

  interface Reads {
    counted: Array<{ query: Record<string, unknown>; props: unknown }>;
    found: Array<{
      query: Record<string, unknown>;
      select: unknown;
      sort: unknown;
      skip: unknown;
      limit: unknown;
      props: unknown;
    }>;
    lookups: Array<Record<string, unknown>>;
  }

  // The reads the list makes, each answered as given.
  function answer(data: {
    perFingerprint: Array<[string, number]>;
    resolvedOrArchived: Array<string>;
  }): Reads {
    const reads: Reads = { counted: [], found: [], lookups: [] };

    jest
      .spyOn(ExceptionInstanceService, "countByFingerprint")
      .mockImplementation((async (args: {
        query: Record<string, unknown>;
        props: unknown;
      }) => {
        reads.counted.push(args);
        return new Map<string, number>(data.perFingerprint);
      }) as never);
    jest.spyOn(ExceptionInstanceService, "findBy").mockImplementation((async (
      args: Reads["found"][number],
    ) => {
      reads.found.push(args);
      return page;
    }) as never);
    jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockImplementation((async (args: Record<string, unknown>) => {
        reads.lookups.push(args);
        return data.resolvedOrArchived;
      }) as never);

    return reads;
  }

  async function list(
    overrides: Partial<typeof exceptionMonitor> = {},
    scope: TelemetryReadScope = PROJECT_WIDE,
  ): Promise<Array<ExceptionInstance>> {
    return await TelemetryRulePreviewService.listExceptions({
      projectId: PROJECT_ID,
      exceptionMonitor: { ...exceptionMonitor, ...overrides },
      query: {
        ...MonitorStepExceptionMonitorUtil.toAnalyticsQuery({
          ...exceptionMonitor,
          ...overrides,
        }),
        // A project the reader names is not the one read.
        projectId: OTHER_PROJECT_ID,
      },
      select: { message: true, time: true },
      sort: { time: SortOrder.Descending },
      skip: 10,
      limit: 11,
      scope,
    });
  }

  test("leaves out the resolved and archived exceptions the page's window holds, by name, of the services the reader may read", async () => {
    const reads: Reads = answer({
      perFingerprint: [
        ["fingerprint-open-a", 3],
        ["fingerprint-resolved-1", 5],
        ["fingerprint-open-b", 2],
      ],
      resolvedOrArchived: ["fingerprint-resolved-1", "fingerprint-archived-2"],
    });

    expect(await list({}, ONLY_SERVICE_A)).toBe(page);

    expect(reads.lookups).toEqual([
      expect.objectContaining({
        projectId: PROJECT_ID,
        resolved: true,
        archived: true,
      }),
    ]);

    // Counted per fingerprint, then read: both of the project, and of service A alone.
    expect(reads.counted).toHaveLength(1);
    expect(reads.found).toHaveLength(1);

    for (const read of [reads.counted[0]!, reads.found[0]!]) {
      expect(read.query["projectId"]).toBe(PROJECT_ID);
      expect(read.query["primaryEntityId"]).toEqual(new Includes([SERVICE_A]));
      expect(read.query["exceptionType"]).toEqual(new Includes(["TypeError"]));
      expect(read.props).toEqual({ isRoot: true });
    }

    expect(reads.counted[0]!.query).not.toHaveProperty("fingerprint");
    // Only the one the window holds is named.
    expect(reads.found[0]!.query["fingerprint"]).toEqual(
      new IncludesNone(["fingerprint-resolved-1"]),
    );
    expect(reads.found[0]).toMatchObject({
      select: { message: true, time: true },
      sort: { time: SortOrder.Descending },
      skip: 10,
      limit: 11,
    });
  });

  test("a window of thousands of them names the others instead: never more than one read takes", async () => {
    const resolved: Array<string> = Array.from(
      { length: 6000 },
      (_value: unknown, index: number): string => {
        return `${String(index).padStart(8, "0")}${"f".repeat(56)}`;
      },
    );
    const reads: Reads = answer({
      perFingerprint: [
        ...resolved.slice(0, 2500).map((fingerprint: string) => {
          return [fingerprint, 1] as [string, number];
        }),
        ["fingerprint-open-b", 2],
        ["fingerprint-open-a", 7],
      ],
      resolvedOrArchived: resolved,
    });

    await list();

    expect(reads.found[0]!.query["fingerprint"]).toEqual(
      new Includes(["fingerprint-open-a", "fingerprint-open-b"]),
    );
    expect(JSON.stringify(reads.found[0]!.query)).not.toContain(resolved[0]!);
    expect(
      (reads.found[0]!.query["fingerprint"] as Includes).values.length,
    ).toBeLessThanOrEqual(WINDOW_FINGERPRINT_LIST_LIMIT);
  });

  test("the resolved and archived exceptions left out are the monitor's: of the services it watches, and of the states it does not count", async () => {
    const reads: Reads = answer({
      perFingerprint: [["fingerprint-open-a", 3]],
      resolvedOrArchived: ["fingerprint-archived-2"],
    });

    await list({
      telemetryServiceIds: [new ObjectID(SERVICE_B)],
      includeResolved: true,
    });

    expect(reads.lookups).toEqual([
      expect.objectContaining({
        telemetryServiceIds: [new ObjectID(SERVICE_B)],
        resolved: false,
        archived: true,
      }),
    ]);
    // None of them in the window: the page is read as asked.
    expect(reads.found[0]!.query).not.toHaveProperty("fingerprint");
  });

  test("a monitor that counts resolved and archived exceptions lists the page as any list does: nothing looked up, nothing counted", async () => {
    const reads: Reads = answer({
      perFingerprint: [],
      resolvedOrArchived: ["fingerprint-resolved-1"],
    });

    await list({ includeResolved: true, includeArchived: true });

    expect(reads.lookups).toEqual([]);
    expect(reads.counted).toEqual([]);
    expect(reads.found).toHaveLength(1);
    expect(reads.found[0]!.query).not.toHaveProperty("fingerprint");
  });

  test("a project with no resolved or archived exception counts nothing first", async () => {
    const reads: Reads = answer({
      perFingerprint: [["fingerprint-open-a", 3]],
      resolvedOrArchived: [],
    });

    await list();

    expect(reads.lookups).toHaveLength(1);
    expect(reads.counted).toEqual([]);
    expect(reads.found[0]!.query).not.toHaveProperty("fingerprint");
  });

  // The page's own condition on fingerprints would take the query's place.
  test("refuses a query that names fingerprints itself, and reads nothing", async () => {
    const reads: Reads = answer({
      perFingerprint: [["fingerprint-resolved-1", 3]],
      resolvedOrArchived: ["fingerprint-resolved-1"],
    });

    await expect(
      TelemetryRulePreviewService.listExceptions({
        projectId: PROJECT_ID,
        exceptionMonitor,
        query: { fingerprint: "fingerprint-resolved-1" },
        select: { message: true },
        sort: { time: SortOrder.Descending },
        skip: 0,
        limit: 10,
        scope: PROJECT_WIDE,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    expect(reads.lookups).toEqual([]);
    expect(reads.counted).toEqual([]);
    expect(reads.found).toEqual([]);
  });
});

describe("Counting per window", () => {
  test("without a start, the windows start on a multiple of their length, as they always did", async () => {
    const captured: Array<Statement> = captureStatements(LogService as never, [
      { windowStart: "2026-10-27 12:00:00", windowCount: "5" },
    ]);

    const windows: Array<{ time: Date; count: number }> =
      await LogService.countPerWindow({
        query: { projectId: PROJECT_ID },
        timeColumnName: "time",
        windowInSeconds: 300,
        props: { isRoot: true },
      });

    expect(
      windows.map((window: { time: Date; count: number }) => {
        return [window.time.toISOString(), window.count];
      }),
    ).toEqual([["2026-10-27T12:00:00.000Z", 5]]);
    expect(inline(captured[0]!)).toContain(
      "toStartOfInterval(`time`, INTERVAL 300 SECOND) AS windowStart",
    );
  });

  test("from a start, every window is counted from it and read back on its second", async () => {
    const captured: Array<Statement> = captureStatements(LogService as never, [
      { windowStart: "1793060251", windowCount: "23" },
    ]);

    const windows: Array<{ time: Date; count: number }> =
      await LogService.countPerWindow({
        query: { projectId: PROJECT_ID },
        timeColumnName: "time",
        windowInSeconds: 300,
        windowsStartAt: new Date("2026-10-27T00:07:31.000Z"),
        props: { isRoot: true },
      });

    expect(
      windows.map((window: { time: Date; count: number }) => {
        return [window.time.toISOString(), window.count];
      }),
    ).toEqual([["2026-10-27T00:17:31.000Z", 23]]);

    const sql: string = inline(captured[0]!);
    expect(sql).toContain(
      "intDiv(toUnixTimestamp(`time`) - 1793059651, 300) * 300 + 1793059651 AS windowStart",
    );
    expect(sql).toContain("GROUP BY windowStart ORDER BY windowStart ASC");
  });

  test("refuses a start that is not on a whole second", async () => {
    captureStatements(LogService as never, []);

    for (const windowsStartAt of [
      new Date("2026-10-27T00:07:31.250Z"),
      new Date(Number.NaN),
    ]) {
      await expect(
        LogService.countPerWindow({
          query: { projectId: PROJECT_ID },
          timeColumnName: "time",
          windowInSeconds: 60,
          windowsStartAt,
          props: { isRoot: true },
        }),
      ).rejects.toBeInstanceOf(BadDataException);
    }
  });

  test("refuses a column the model does not have, and a window that is not whole seconds", async () => {
    captureStatements(LogService as never, []);

    await expect(
      LogService.countPerWindow({
        query: { projectId: PROJECT_ID },
        timeColumnName: "notAColumn",
        windowInSeconds: 60,
        props: { isRoot: true },
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    for (const windowInSeconds of [0, -60, 1.5, Number.NaN]) {
      await expect(
        LogService.countPerWindow({
          query: { projectId: PROJECT_ID },
          timeColumnName: "time",
          windowInSeconds,
          props: { isRoot: true },
        }),
      ).rejects.toBeInstanceOf(BadDataException);
    }
  });
});
