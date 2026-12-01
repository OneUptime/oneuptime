import MetricService from "../../../Server/Services/MetricService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../Server/Utils/Logger";
import { MONITOR_STEP_COLUMN_RETRY_AFTER_MS } from "../../../Server/Utils/Monitor/MonitorStepColumnReads";
import Metric from "../../../Models/AnalyticsModels/Metric";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ClickHouseError } from "@clickhouse/client";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The statement an over-time window and a match history are read with
 * (MetricService.readMonitorWindowRows): every probe result reads one for
 * each over-time filter its criteria reach, so it is the read monitoring
 * sends ClickHouse most. On 2026-11-28 the find it replaced - `_id` read and
 * sorted by, the key range read twice to page exactly (__sortKeyTopValues),
 * the attributes map read for every row beside the monitor's - ran 18,904
 * times in 30 minutes at 17 seconds each and kept ClickHouse's 16 cores
 * busy. This pins what is left: one pass over the sort key, in PREWHERE,
 * reading each row's time, value and the attributes asked for.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STEP_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

const START: Date = new Date("2026-11-28T19:10:00.000Z");
const END: Date = new Date("2026-11-28T19:20:00.000Z");

describe("MetricService.readMonitorWindowRows", () => {
  let statements: Array<Statement> = [];
  let rows: Array<JSONObject> = [];

  beforeEach(() => {
    statements = [];
    rows = [];

    jest
      .spyOn(MetricService, "executeQuery")
      .mockImplementation(
        async (statement: Statement | string): Promise<never> => {
          statements.push(statement as Statement);

          return {
            json: async (): Promise<{ data: Array<JSONObject> }> => {
              return { data: rows };
            },
          } as never;
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function read(
    overrides: Partial<
      Parameters<typeof MetricService.readMonitorWindowRows>[0]
    > = {},
  ): Promise<Array<Metric>> {
    return MetricService.readMonitorWindowRows({
      projectId: PROJECT_ID,
      monitorId: MONITOR_ID,
      metricName: "oneuptime.monitor.response.time",
      windowStart: START,
      windowEnd: END,
      attributes: { monitorStepId: [STEP_ID, ""] },
      limit: 10000,
      ...overrides,
    });
  }

  test("reads the window in one pass, the sort key in PREWHERE, the step's column after it", async () => {
    await read();

    expect(statements).toHaveLength(1);

    const query: string = statements[0]!.query;
    const params: Record<string, unknown> = statements[0]!.query_params;

    /*
     * The sort key, in order (projectId, name, primaryEntityId, time), then
     * the step by its own column (#11581), not by the attributes map.
     */
    expect(query).toMatch(
      /PREWHERE projectId = \{p\d+:String\} AND name = \{p\d+:String\} AND primaryEntityId = \{p\d+:String\} AND time >= \{p\d+:DateTime64\(9\)\} AND time <= \{p\d+:DateTime64\(9\)\} WHERE isNotNull\(value\) AND monitorStepId IN \{p\d+:Array\(String\)\} AND retentionDate >= now\(\) ORDER BY time DESC LIMIT \{p\d+:Int32\}/,
    );
    expect(Object.values(params)).toEqual(
      expect.arrayContaining([
        PROJECT_ID.toString(),
        "oneuptime.monitor.response.time",
        MONITOR_ID.toString(),
        [STEP_ID, ""],
        10000,
      ]),
    );

    // Nothing from the criteria reaches the text.
    expect(query).not.toContain(STEP_ID);
    expect(query).not.toContain(MONITOR_ID.toString());
    expect(query).toContain("max_execution_time = 45");
  });

  test("reads each row's time and value, never its id, its attributes or a page bound", async () => {
    await read();

    const query: string = statements[0]!.query;

    expect(query).toMatch(/^SELECT time, value FROM /);
    expect(query).not.toContain("_id");
    expect(query).not.toContain("__sortKey");
    expect(query).not.toContain("GLOBAL IN");
    expect(query).not.toContain("OFFSET");
    // A window of one step reads no part of the map at all.
    expect(query).not.toContain("attributes");
  });

  test("one step value is an equality on the column", async () => {
    await read({ attributes: { monitorStepId: STEP_ID } });

    expect(statements[0]!.query).toMatch(
      /WHERE isNotNull\(value\) AND monitorStepId = \{p\d+:String\} AND retentionDate/,
    );
    expect(Object.values(statements[0]!.query_params)).toContain(STEP_ID);
    expect(statements[0]!.query).not.toContain(STEP_ID);
  });

  test("reads the attributes asked for, each by its key, and hands them back as the row's", async () => {
    rows = [
      {
        time: "2026-11-28 19:19:00.000000000",
        value: 1,
        attribute0: "probe-a",
      },
      {
        time: "2026-11-28 19:18:00.000000000",
        value: 0,
        attribute0: "",
      },
    ];

    const metrics: Array<Metric> = await read({
      attributes: { criteriaFilterKey: "abc" },
      readAttributeKeys: ["probeId"],
    });

    const query: string = statements[0]!.query;

    expect(query).toMatch(
      /^SELECT time, value, attributes\[\{p\d+:String\}\] AS attribute0 FROM /,
    );
    expect(query).toMatch(
      /WHERE isNotNull\(value\) AND attributes\[\{p\d+:String\}\] = \{p\d+:String\} AND retentionDate/,
    );
    expect(Object.values(statements[0]!.query_params)).toEqual(
      expect.arrayContaining(["probeId", "criteriaFilterKey", "abc"]),
    );

    expect(metrics).toHaveLength(2);
    expect(metrics[0]!.value).toBe(1);
    expect(metrics[0]!.attributes).toEqual({ probeId: "probe-a" });
    // A map reads a missing key as "": the row has no such attribute.
    expect(metrics[1]!.attributes).toEqual({});
  });

  test("hands back each row's time and value as the find did", async () => {
    rows = [{ time: "2026-11-28 19:19:00.000000000", value: 250 }];

    const metrics: Array<Metric> = await read();

    expect(metrics).toHaveLength(1);
    expect(metrics[0]).toBeInstanceOf(Metric);
    expect(metrics[0]!.value).toBe(250);
    expect(metrics[0]!.time).toBeDefined();
    expect(metrics[0]!.attributes).toBeUndefined();
  });

  test("with no attribute filter, reads every row of the series in the window", async () => {
    await read({ attributes: undefined });

    expect(statements[0]!.query).toMatch(
      /WHERE isNotNull\(value\) AND retentionDate >= now\(\) ORDER BY/,
    );
  });

  test("a step list with no value matches no row, never every row", async () => {
    await read({ attributes: { monitorStepId: [] } });

    expect(statements[0]!.query).toContain(" AND 0");
  });

  test.each([0, -1, Number.NaN, Number.POSITIVE_INFINITY])(
    "refuses a limit of %p rows",
    async (limit: number) => {
      await expect(read({ limit: limit })).rejects.toBeInstanceOf(
        BadDataException,
      );
      expect(statements).toHaveLength(0);
    },
  );

  test("reads a limit with a fraction as its whole rows", async () => {
    await read({ limit: 2.5 });

    expect(statements[0]!.query_params).toEqual(
      expect.objectContaining({
        [Object.keys(statements[0]!.query_params).pop()!]: 2,
      }),
    );
  });
});

/*
 * A step is filtered by the monitorStepId column (#11581), which reaches a
 * table when its schema is synced: the migrate Job does not hold the upgrade
 * back, and a cluster's host can apply the ALTER after the others. Until a
 * table has it, ClickHouse refuses a read that names it, and every monitor
 * read of a step - the over-time window, the counted window, the previous
 * check - is sent again with the step read from the map, as before the
 * column, and the next reads go to the map for five minutes.
 */
describe("a step's column, and the map while a table refuses it", () => {
  const NOW: number = Date.parse("2026-11-29T12:00:00.000Z");

  // ClickHouse 26.7's refusal of a column the table does not have.
  const REFUSAL: ClickHouseError = new ClickHouseError({
    code: "47",
    type: "UNKNOWN_IDENTIFIER",
    message:
      "Unknown expression or function identifier `monitorStepId` in scope SELECT time, value FROM oneuptime.MetricItemV3 WHERE monitorStepId IN _CAST(['s', ''], 'Array(String)'). ",
  });

  let statements: Array<Statement> = [];
  let refusesColumn: boolean = true;
  let failure: Error | null = null;
  let clock: number = NOW;
  let warn: ReturnType<typeof jest.spyOn>;

  const namesColumn: (statement: Statement) => boolean = (
    statement: Statement,
  ): boolean => {
    return statement.query.includes(" AND monitorStepId ");
  };

  beforeEach(() => {
    statements = [];
    refusesColumn = true;
    failure = null;
    clock = NOW;
    MetricService.monitorStepColumn.reset();

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return clock;
    });
    warn = jest.spyOn(logger, "warn").mockImplementation((): void => {});

    jest
      .spyOn(MetricService, "executeQuery")
      .mockImplementation(
        async (statement: Statement | string): Promise<never> => {
          statements.push(statement as Statement);

          if (failure) {
            throw failure;
          }

          if (refusesColumn && namesColumn(statement as Statement)) {
            throw REFUSAL;
          }

          return {
            json: async (): Promise<{ data: Array<JSONObject> }> => {
              return {
                data: [
                  {
                    time: "2026-11-28 19:19:00.000000000",
                    value: 7,
                    g0: "probe-a",
                    checkCount: 3,
                    previousValue: 7,
                    previousAt: "2026-11-28 19:19:00.000000000",
                  },
                ],
              };
            },
          } as never;
        },
      );
  });

  afterEach(() => {
    MetricService.monitorStepColumn.reset();
    jest.restoreAllMocks();
  });

  /*
   * A read of each kind, with the attributes its filter takes and those it
   * reads from the map besides (`mapReads`): none, as an over-time window
   * reads, unless a test says - a counted window's probes.
   */
  type StepRead = (
    attributes: Record<string, string | Array<string>>,
    mapReads?: Array<string>,
  ) => Promise<Array<unknown>>;

  const READS: Array<[string, StepRead]> = [
    [
      "readMonitorWindowRows",
      (
        attributes: Record<string, string | Array<string>>,
        mapReads: Array<string> = [],
      ) => {
        return MetricService.readMonitorWindowRows({
          projectId: PROJECT_ID,
          monitorId: MONITOR_ID,
          metricName: "oneuptime.monitor.response.time",
          windowStart: START,
          windowEnd: END,
          attributes: attributes,
          readAttributeKeys: mapReads,
          limit: 10000,
        });
      },
    ],
    [
      "summarizeMonitorChecks",
      (
        attributes: Record<string, string | Array<string>>,
        mapReads: Array<string> = [],
      ) => {
        return MetricService.summarizeMonitorChecks({
          projectId: PROJECT_ID,
          monitorId: MONITOR_ID,
          metricName: "oneuptime.monitor.online",
          windowStart: START,
          windowEnd: END,
          attributes: attributes,
          groupByAttributeKeys: mapReads,
          condition: { comparison: "ne", threshold: 1 },
        });
      },
    ],
    [
      "readPreviousMonitorChecks",
      (
        attributes: Record<string, string | Array<string>>,
        mapReads: Array<string> = [],
      ) => {
        return MetricService.readPreviousMonitorChecks({
          projectId: PROJECT_ID,
          monitorId: MONITOR_ID,
          metricName: "oneuptime.monitor.response.time",
          windowStart: START,
          before: END,
          attributes: attributes,
          groupByAttributeKeys: mapReads,
        });
      },
    ],
  ];

  describe.each(READS)("%s", (_name: string, read: StepRead) => {
    test("a read whose column is refused is sent again with the step from the map, and hands back its rows", async () => {
      const rows: Array<unknown> = await read({
        monitorStepId: [STEP_ID, ""],
      });

      expect(rows).toHaveLength(1);
      expect(statements).toHaveLength(2);

      expect(namesColumn(statements[0]!)).toBe(true);

      // The same read, with the step from the map, as it was before #11581.
      const again: Statement = statements[1]!;
      expect(namesColumn(again)).toBe(false);
      expect(again.query).toMatch(
        /AND attributes\[\{p\d+:String\}\] IN \{p\d+:Array\(String\)\}/,
      );
      expect(Object.values(again.query_params)).toEqual(
        expect.arrayContaining(["monitorStepId", [STEP_ID, ""]]),
      );
      expect(again.query).not.toContain(STEP_ID);

      // Said once, for the five minutes.
      expect(warn).toHaveBeenCalledTimes(1);
    });

    test("for five minutes after, reads filter the map without trying the column; then the column again", async () => {
      await read({ monitorStepId: [STEP_ID] });
      statements = [];

      clock = NOW + MONITOR_STEP_COLUMN_RETRY_AFTER_MS - 1;
      await read({ monitorStepId: [STEP_ID] });

      expect(statements).toHaveLength(1);
      expect(namesColumn(statements[0]!)).toBe(false);

      // The migrate Job has added the column by now.
      refusesColumn = false;
      statements = [];
      clock = NOW + MONITOR_STEP_COLUMN_RETRY_AFTER_MS;

      await read({ monitorStepId: [STEP_ID] });
      await read({ monitorStepId: [STEP_ID] });

      expect(statements).toHaveLength(2);
      expect(namesColumn(statements[0]!)).toBe(true);
      expect(namesColumn(statements[1]!)).toBe(true);
      expect(warn).toHaveBeenCalledTimes(1);
    });

    test("any other failure is the read's own: it fails once, and the next read tries the column", async () => {
      failure = new ClickHouseError({
        code: "159",
        type: "TIMEOUT_EXCEEDED",
        message: "Timeout exceeded: elapsed 45 seconds. ",
      });

      await expect(read({ monitorStepId: [STEP_ID] })).rejects.toBe(failure);
      expect(statements).toHaveLength(1);

      failure = null;
      refusesColumn = false;
      statements = [];

      await read({ monitorStepId: [STEP_ID] });

      expect(statements).toHaveLength(1);
      expect(namesColumn(statements[0]!)).toBe(true);
      expect(warn).not.toHaveBeenCalled();
    });

    test("a read that decodes the map anyway - for an attribute it reads, groups by or filters - takes its step from it", async () => {
      for (const [attributes, mapReads] of [
        [{ monitorStepId: [STEP_ID, ""] }, ["probeId"]],
        [{ diskPath: "/data", monitorStepId: [STEP_ID] }, []],
      ] as Array<[Record<string, string | Array<string>>, Array<string>]>) {
        statements = [];

        const rows: Array<unknown> = await read(attributes, mapReads);

        expect(rows).toHaveLength(1);
        // Never refused: one statement, the step from the map, as before #11581.
        expect(statements).toHaveLength(1);
        expect(namesColumn(statements[0]!)).toBe(false);
        expect(statements[0]!.query).toMatch(
          /attributes\[\{p\d+:String\}\] IN \{p\d+:Array\(String\)\}/,
        );
        expect(Object.values(statements[0]!.query_params)).toEqual(
          expect.arrayContaining(["monitorStepId"]),
        );
      }

      expect(warn).not.toHaveBeenCalled();
      expect(MetricService.monitorStepColumn.readsColumn()).toBe(true);
    });

    test("a read that filters no step never names the column, and its failure is its own", async () => {
      failure = REFUSAL;

      await expect(read({ criteriaFilterKey: "abc" })).rejects.toBe(REFUSAL);

      expect(statements).toHaveLength(1);
      expect(namesColumn(statements[0]!)).toBe(false);
      expect(statements[0]!.query).not.toContain("monitorStepId");
      expect(MetricService.monitorStepColumn.readsColumn()).toBe(true);
    });

    test("a read already on the map that fails is not sent again", async () => {
      await read({ monitorStepId: [STEP_ID] });
      statements = [];
      failure = REFUSAL;

      await expect(read({ monitorStepId: [STEP_ID] })).rejects.toBe(REFUSAL);
      expect(statements).toHaveLength(1);
      expect(namesColumn(statements[0]!)).toBe(false);
    });
  });
});
