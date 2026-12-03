import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import ExceptionMonitorTemplateExceptions, {
  ExceptionMonitorCheck,
  TEMPLATE_EXCEPTION_CANDIDATE_LIMIT,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorTemplateExceptions";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorExclusion";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import logger from "../../../../Server/Utils/Logger";
import {
  ExceptionGroupRow,
  ExceptionOccurrenceRow,
  ExceptionReads,
  mockExceptionGroupsInMemory,
  valuesOf,
  windowOf,
} from "../../TestingUtils/ExceptionGroupsInMemory";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import { CheckOn, FilterType } from "../../../../Types/Monitor/CriteriaFilter";
import ExceptionMonitorResponse from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import {
  MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH,
  MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH,
  TEMPLATE_TEXT_CUT_MARK,
} from "../../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../../../Types/Monitor/MonitorStepExceptionMonitor";
import ObjectID from "../../../../Types/ObjectID";

/*
 * WHAT {{exceptions}} HOLDS (#12517), with the databases in memory: a
 * project's exception groups (Postgres) and their occurrences (ClickHouse),
 * read the way the services read them. Which exceptions a record lists - the
 * criteria's new or regressed ones, else the counted ones - the most
 * occurrences first and at most five; what each says; that every read is the
 * monitor's project's, that merged exceptions count as one, and that a read
 * is made only for a record whose templates name {{exceptions}}, once per
 * check, and never stops the record from opening.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12517000-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12517000-2222-4222-8222-222222222222",
);
const CHECKOUT_SERVICE_ID: ObjectID = new ObjectID(
  "12517000-3333-4333-8333-333333333333",
);
const BILLING_SERVICE_ID: ObjectID = new ObjectID(
  "12517000-4444-4444-8444-444444444444",
);

const UNTIL: Date = new Date("2026-12-03T10:00:00.000Z");
const WINDOW_START: Date = new Date("2026-12-03T09:55:00.000Z");
const DASHBOARD: string = "https://oneuptime.example.com/dashboard";

type GroupRow = ExceptionGroupRow;
type OccurrenceRow = ExceptionOccurrenceRow;

let groups: Array<GroupRow>;
let occurrences: Array<OccurrenceRow>;
let countCalls: ExceptionReads["counts"];
let groupFinds: ExceptionReads["groupFinds"];
let fingerprintLookups: ExceptionReads["fingerprintLookups"];
let nameLookups: ExceptionReads["nameLookups"];

function id(index: number): string {
  return `12517000-aaaa-4aaa-8aaa-${String(index).padStart(12, "0")}`;
}

function group(index: number, overrides: Partial<GroupRow> = {}): GroupRow {
  return {
    id: id(index),
    projectId: PROJECT_ID,
    fingerprint: `fp-${index}`,
    exceptionType: "TypeError",
    message: `Cannot read properties of undefined (reading 'item${index}')`,
    stackTrace: `TypeError: Cannot read properties of undefined\n    at Cart.total (cart.js:${index}:7)`,
    environment: "production",
    serviceId: CHECKOUT_SERVICE_ID,
    ...overrides,
  };
}

function occur(
  fingerprint: string,
  times: number,
  options: {
    environment?: string;
    minutesAgo?: number;
    projectId?: ObjectID;
  } = {},
): Array<OccurrenceRow> {
  return Array.from({ length: times }, (): OccurrenceRow => {
    return {
      projectId: options.projectId || PROJECT_ID,
      fingerprint,
      environment: options.environment ?? "production",
      minutesAgo: options.minutesAgo ?? 1,
    };
  });
}

beforeEach(() => {
  groups = [];
  occurrences = [];

  const reads: ExceptionReads = mockExceptionGroupsInMemory({
    groups: (): Array<GroupRow> => {
      return groups;
    },
    occurrences: (): Array<OccurrenceRow> => {
      return occurrences;
    },
    until: UNTIL,
    dashboardUrl: DASHBOARD,
    serviceNames: new Map([
      [CHECKOUT_SERVICE_ID.toString(), "checkout-api"],
      [BILLING_SERVICE_ID.toString(), "billing-worker"],
    ]),
  });

  countCalls = reads.counts;
  groupFinds = reads.groupFinds;
  fingerprintLookups = reads.fingerprintLookups;
  nameLookups = reads.nameLookups;

  jest.spyOn(logger, "error").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

function config(
  overrides: Partial<MonitorStepExceptionMonitor> = {},
): MonitorStepExceptionMonitor {
  return {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    telemetryServiceIds: [CHECKOUT_SERVICE_ID, BILLING_SERVICE_ID],
    lastXSecondsOfExceptions: 300,
    ...overrides,
  };
}

// The window's occurrences of the project per fingerprint, as the check reads them.
function windowCountsOf(rows: Array<OccurrenceRow>): Map<string, number> {
  const counts: Map<string, number> = new Map<string, number>();

  for (const row of rows) {
    if (row.projectId.toString() === PROJECT_ID.toString()) {
      counts.set(row.fingerprint, (counts.get(row.fingerprint) || 0) + 1);
    }
  }

  return counts;
}

/*
 * A check of the monitor, as the worker answers it and registers what it
 * counted beside the answer: its count query, leaving out the resolved and
 * archived exceptions its window holds, those it leaves out, and the
 * window's occurrences per fingerprint its count read (#12264).
 */
function check(
  data: {
    config?: Partial<MonitorStepExceptionMonitor>;
    excludedFingerprints?: Array<string>;
    exceptionCount?: number;
    windowCounts?: Map<string, number>;
  } = {},
): ExceptionMonitorResponse {
  const answer: ExceptionMonitorResponse = {
    projectId: PROJECT_ID,
    monitorId: ObjectID.generate(),
    exceptionCount: data.exceptionCount ?? 7,
    exceptionQuery: {},
  };
  const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of(
    data.excludedFingerprints || [],
  );
  const windowCounts: Map<string, number> =
    data.windowCounts || windowCountsOf(occurrences);
  const registered: ExceptionMonitorCheck = {
    projectId: PROJECT_ID,
    config: config(data.config),
    countQuery: ExceptionMonitorExclusion.withExcludedOf(
      {
        projectId: PROJECT_ID,
        time: new InBetween(WINDOW_START, UNTIL),
      },
      windowCounts,
      excluded,
    ),
    excluded,
    windowCounts,
    evaluateUntil: UNTIL,
  };

  ExceptionMonitorTemplateExceptions.register(answer, registered);

  return answer;
}

function criteria(checkOns: Array<CheckOn>): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: checkOns.map((checkOn: CheckOn) => {
      return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
    }),
  };
  return instance;
}

async function listed(
  answer: unknown,
  checkOns: Array<CheckOn> = [CheckOn.ExceptionCount],
  templates: Array<string | undefined> = [
    "{{exceptions[0].type}}",
    undefined,
    undefined,
  ],
): Promise<Array<JSONObject>> {
  return await ExceptionMonitorTemplateExceptions.read({
    dataToProcess: answer as DataToProcess,
    criteriaInstance: criteria(checkOns),
    templates,
  });
}

function typesAndCounts(items: Array<JSONObject>): Array<[unknown, unknown]> {
  return items.map((item: JSONObject): [unknown, unknown] => {
    return [item["message"], item["occurrenceCount"]];
  });
}

const MINUTE_AGO: Date = new Date(UNTIL.getTime() - 60000);
const TWO_MINUTES_AGO: Date = new Date(UNTIL.getTime() - 120000);
const AN_HOUR_AGO: Date = new Date(UNTIL.getTime() - 3600000);

describe("what a record of the check lists", () => {
  test("the counted exceptions, the most occurrences first, each with what it says and the link to its page", async () => {
    groups = [
      group(1, { message: "cart is undefined" }),
      group(2, {
        exceptionType: "TimeoutError",
        message: "upstream timed out",
        serviceId: BILLING_SERVICE_ID,
        environment: "staging",
      }),
    ];
    occurrences = [
      ...occur("fp-1", 3),
      ...occur("fp-2", 5, { environment: "production" }),
    ];

    const items: Array<JSONObject> = await listed(check());

    expect(items).toEqual([
      {
        type: "TimeoutError",
        message: "upstream timed out",
        stackTrace: groups[1]!.stackTrace,
        serviceName: "billing-worker",
        // The environment of its newest occurrence, not the group's first.
        environment: "production",
        occurrenceCount: 5,
        url: `${DASHBOARD}/${PROJECT_ID.toString()}/exceptions/${id(2)}`,
      },
      {
        type: "TypeError",
        message: "cart is undefined",
        stackTrace: groups[0]!.stackTrace,
        serviceName: "checkout-api",
        environment: "production",
        occurrenceCount: 3,
        url: `${DASHBOARD}/${PROJECT_ID.toString()}/exceptions/${id(1)}`,
      },
    ]);
  });

  test("at most five, of more candidates than that", async () => {
    groups = Array.from({ length: 8 }, (_: unknown, index: number) => {
      return group(index + 1, { message: `error ${index + 1}` });
    });
    occurrences = groups.flatMap((row: GroupRow, index: number) => {
      return occur(row.fingerprint, index + 1);
    });

    const items: Array<JSONObject> = await listed(check());

    expect(typesAndCounts(items)).toEqual([
      ["error 8", 8],
      ["error 7", 7],
      ["error 6", 6],
      ["error 5", 5],
      ["error 4", 4],
    ]);
    // The candidates are read with room to spare, and counted together.
    expect(countCalls[0]!.limit).toBe(TEMPLATE_EXCEPTION_CANDIDATE_LIMIT);
  });

  /*
   * #12264: the window's occurrences per fingerprint, as the check's count
   * read them, choose the candidates; the read names those alone, never a
   * list of what is left out.
   */
  test("the candidates are the most frequent of the window's counted occurrences, named and read alone", async () => {
    groups = Array.from({ length: 30 }, (_: unknown, index: number) => {
      return group(index + 1, { message: `error ${index + 1}` });
    });
    occurrences = groups.flatMap((row: GroupRow, index: number) => {
      return occur(row.fingerprint, index + 1);
    });

    const items: Array<JSONObject> = await listed(
      check({ excludedFingerprints: ["fp-30", "fp-28", "not-in-the-window"] }),
    );

    expect(typesAndCounts(items)).toEqual([
      ["error 29", 29],
      ["error 27", 27],
      ["error 26", 26],
      ["error 25", 25],
      ["error 24", 24],
    ]);

    const named: Array<string> = valuesOf(countCalls[0]!.query["fingerprint"]);
    expect(countCalls[0]!.query["fingerprint"]).toBeInstanceOf(Includes);
    expect(named).toHaveLength(TEMPLATE_EXCEPTION_CANDIDATE_LIMIT);
    expect(named[0]).toBe("fp-29");
    expect(named).not.toContain("fp-30");
    expect(named).not.toContain("fp-28");
  });

  test("a window of nothing but left-out exceptions lists none and reads none", async () => {
    groups = [group(1), group(2)];
    occurrences = [...occur("fp-1", 3), ...occur("fp-2", 1)];

    expect(
      await listed(check({ excludedFingerprints: ["fp-1", "fp-2"] })),
    ).toEqual([]);
    expect(countCalls).toEqual([]);
  });

  test("the most frequent: the most first, ties by fingerprint, none blank, none left out", () => {
    expect(
      ExceptionMonitorTemplateExceptions.getMostFrequent(
        new Map<string, number>([
          ["fp-b", 3],
          ["", 50],
          ["fp-a", 3],
          ["fp-left-out", 40],
          ["fp-c", 7],
          ["fp-none", 0],
        ]),
        ExceptionMonitorExclusion.of(["fp-left-out"]),
      ),
    ).toEqual(["fp-c", "fp-a", "fp-b"]);

    const many: Map<string, number> = new Map<string, number>(
      Array.from({ length: 100 }, (_: unknown, index: number) => {
        return [`fp-${String(index).padStart(3, "0")}`, 1];
      }),
    );

    expect(
      ExceptionMonitorTemplateExceptions.getMostFrequent(
        many,
        ExceptionMonitorExclusion.of([]),
      ),
    ).toHaveLength(TEMPLATE_EXCEPTION_CANDIDATE_LIMIT);
  });

  test("the environment of each exception's newest occurrence in the window", async () => {
    groups = [group(1, { environment: "production" })];
    occurrences = [
      ...occur("fp-1", 2, { environment: "production", minutesAgo: 4 }),
      ...occur("fp-1", 1, { environment: "staging", minutesAgo: 1 }),
    ];

    const items: Array<JSONObject> = await listed(check());

    expect(items[0]!["environment"]).toBe("staging");
    expect(items[0]!["occurrenceCount"]).toBe(3);
  });

  test("the exception's own environment when its occurrences carried none, and empty texts as empty", async () => {
    groups = [
      group(1, {
        environment: "production",
        exceptionType: "",
        message: "",
        stackTrace: "",
        serviceId: undefined,
      }),
    ];
    occurrences = occur("fp-1", 1, { environment: "" });

    const items: Array<JSONObject> = await listed(check());

    expect(items[0]).toEqual({
      type: "",
      message: "",
      stackTrace: "",
      serviceName: "",
      environment: "production",
      occurrenceCount: 1,
      url: `${DASHBOARD}/${PROJECT_ID.toString()}/exceptions/${id(1)}`,
    });
  });

  test("a long message and a long stack trace are bounded", async () => {
    const message: string = `Validation failed: ${"field is required; ".repeat(200)}`;
    const stackTrace: string = [
      "Error: Validation failed",
      ...Array.from({ length: 300 }, (_: unknown, index: number) => {
        return `    at step${index} (/app/src/validate.js:${index}:3)`;
      }),
    ].join("\n");

    groups = [group(1, { message, stackTrace })];
    occurrences = occur("fp-1", 1);

    const [item] = await listed(check());

    expect((item!["message"] as string).length).toBe(
      MAX_TEMPLATE_EXCEPTION_MESSAGE_LENGTH,
    );
    expect(item!["message"] as string).toMatch(
      new RegExp(`${TEMPLATE_TEXT_CUT_MARK}$`),
    );
    expect((item!["stackTrace"] as string).length).toBeLessThanOrEqual(
      MAX_TEMPLATE_EXCEPTION_STACK_TRACE_LENGTH,
    );
    expect(item!["stackTrace"] as string).toContain("Error: Validation failed");
    expect(item!["stackTrace"] as string).toContain(
      "at step299 (/app/src/validate.js:299:3)",
    );
  });

  test("an empty list when nothing was counted", async () => {
    groups = [group(1)];
    occurrences = [];

    expect(await listed(check())).toEqual([]);
    // Nothing to describe: no group was read.
    expect(groupFinds).toEqual([]);
  });

  test("an exception deleted since it was counted is left out", async () => {
    groups = [group(1), group(2)];
    occurrences = [...occur("fp-1", 2), ...occur("fp-2", 1)];

    // The in-memory read above, its row for exception 1 gone.
    const findBy: (data: never) => Promise<Array<TelemetryException>> = (
      TelemetryExceptionService.findBy as unknown as jest.Mock
    ).getMockImplementation() as never;

    jest
      .spyOn(TelemetryExceptionService, "findBy")
      .mockImplementation((async (data: {
        query: Record<string, unknown>;
      }): Promise<Array<TelemetryException>> => {
        const rows: Array<TelemetryException> = await findBy(data as never);

        return rows.filter((row: TelemetryException) => {
          return row.id?.toString() !== id(1);
        });
      }) as never);

    expect(typesAndCounts(await listed(check()))).toEqual([
      [groups[1]!.message, 1],
    ]);
  });
});

describe("the new and regressed exceptions a criteria judges", () => {
  test("New Exceptions lists the exceptions first seen in the window, with the monitor's filters", async () => {
    groups = [
      group(1, { message: "old and busy", firstSeenAt: AN_HOUR_AGO }),
      group(2, { message: "new", firstSeenAt: TWO_MINUTES_AGO }),
      group(3, {
        message: "new elsewhere",
        firstSeenAt: MINUTE_AGO,
        serviceId: ObjectID.generate(),
      }),
    ];
    occurrences = [
      ...occur("fp-1", 50),
      ...occur("fp-2", 2),
      ...occur("fp-3", 9),
    ];

    const items: Array<JSONObject> = await listed(check(), [
      CheckOn.NewExceptionCount,
    ]);

    expect(typesAndCounts(items)).toEqual([["new", 2]]);

    const newQuery: Record<string, unknown> = groupFinds[0]!;
    expect(newQuery["projectId"]).toBe(PROJECT_ID);
    expect(newQuery["primaryEntityId"]).toEqual(
      new Includes([CHECKOUT_SERVICE_ID, BILLING_SERVICE_ID]),
    );
    expect(newQuery["isResolved"]).toBe(false);
    expect(newQuery["isArchived"]).toBe(false);
    // The check's window: its start, and not its end (TelemetryCheckWindow).
    expect(windowOf(newQuery["firstSeenAt"])).toEqual({
      start: WINDOW_START,
      end: UNTIL,
      includesEnd: false,
    });
  });

  test("Regressed Exceptions lists the ones back in the window and still open", async () => {
    groups = [
      group(1, { message: "back", regressedAt: MINUTE_AGO }),
      group(2, {
        message: "back and resolved again",
        regressedAt: MINUTE_AGO,
        isResolved: true,
      }),
      group(3, { message: "back long ago", regressedAt: AN_HOUR_AGO }),
    ];
    occurrences = [
      ...occur("fp-1", 1),
      ...occur("fp-2", 4),
      ...occur("fp-3", 4),
    ];

    const items: Array<JSONObject> = await listed(check(), [
      CheckOn.RegressedExceptionCount,
    ]);

    expect(typesAndCounts(items)).toEqual([["back", 1]]);
    expect(groupFinds[0]!["isResolved"]).toBe(false);
  });

  test("both, each once, the most occurrences first", async () => {
    groups = [
      group(1, { message: "new", firstSeenAt: MINUTE_AGO }),
      group(2, { message: "back", regressedAt: MINUTE_AGO }),
      group(3, {
        message: "new and back",
        firstSeenAt: TWO_MINUTES_AGO,
        regressedAt: MINUTE_AGO,
      }),
    ];
    occurrences = [
      ...occur("fp-1", 1),
      ...occur("fp-2", 6),
      ...occur("fp-3", 3),
    ];

    const items: Array<JSONObject> = await listed(check(), [
      CheckOn.NewExceptionCount,
      CheckOn.RegressedExceptionCount,
    ]);

    expect(typesAndCounts(items)).toEqual([
      ["back", 6],
      ["new and back", 3],
      ["new", 1],
    ]);
  });

  test("the counted ones, when the criteria matched on another of its filters and none is new", async () => {
    groups = [group(1, { message: "busy", firstSeenAt: AN_HOUR_AGO })];
    occurrences = occur("fp-1", 12);

    const items: Array<JSONObject> = await listed(check(), [
      CheckOn.NewExceptionCount,
      CheckOn.ExceptionCount,
    ]);

    expect(typesAndCounts(items)).toEqual([["busy", 12]]);
  });

  test("with an infrastructure entity filter, only the groups of the window's occurrences from those entities", async () => {
    groups = [
      group(1, { message: "on the host", firstSeenAt: MINUTE_AGO }),
      group(2, { message: "elsewhere", firstSeenAt: MINUTE_AGO }),
      group(3, { message: "resolved, on the host", firstSeenAt: MINUTE_AGO }),
    ];
    occurrences = [
      ...occur("fp-1", 1),
      ...occur("fp-2", 1),
      ...occur("fp-3", 1),
    ];

    const fingerprintsRead: SpyInstance<
      typeof ExceptionInstanceService.countByFingerprint
    > = jest.spyOn(ExceptionInstanceService, "countByFingerprint");

    // The window's occurrences from the host, as the check's own count read them.
    const items: Array<JSONObject> = await listed(
      check({
        config: { entityKeys: ["host:checkout-1"] },
        excludedFingerprints: ["fp-3"],
        windowCounts: new Map<string, number>([
          ["fp-1", 1],
          ["fp-3", 1],
        ]),
      }),
      [CheckOn.NewExceptionCount],
    );

    expect(typesAndCounts(items)).toEqual([["on the host", 1]]);
    // Not read again: the check's own read is kept with it.
    expect(fingerprintsRead).not.toHaveBeenCalled();
    expect(groupFinds[0]!["fingerprint"]).toEqual(new Includes(["fp-1"]));
  });

  test("a check registered without its window's counts reads them once, with no fingerprint sent", async () => {
    groups = [
      group(1, { message: "on the host", firstSeenAt: MINUTE_AGO }),
      group(2, { message: "elsewhere", firstSeenAt: MINUTE_AGO }),
    ];
    occurrences = [...occur("fp-1", 1), ...occur("fp-2", 1)];

    const fingerprintsRead: SpyInstance<
      typeof ExceptionInstanceService.countByFingerprint
    > = jest
      .spyOn(ExceptionInstanceService, "countByFingerprint")
      .mockResolvedValue(
        new Map<string, number>([
          ["fp-1", 1],
          ["fp-resolved", 4],
        ]),
      );

    const answer: ExceptionMonitorResponse = {
      projectId: PROJECT_ID,
      monitorId: ObjectID.generate(),
      exceptionCount: 1,
      exceptionQuery: {},
    };

    ExceptionMonitorTemplateExceptions.register(answer, {
      projectId: PROJECT_ID,
      config: config({ entityKeys: ["host:checkout-1"] }),
      countQuery: {
        projectId: PROJECT_ID,
        time: new InBetween(WINDOW_START, UNTIL),
      },
      excluded: ExceptionMonitorExclusion.of(["fp-resolved"]),
      evaluateUntil: UNTIL,
    });

    const items: Array<JSONObject> = await listed(answer, [
      CheckOn.NewExceptionCount,
    ]);

    expect(typesAndCounts(items)).toEqual([["on the host", 1]]);
    expect(fingerprintsRead).toHaveBeenCalledTimes(1);

    const query: Record<string, unknown> = fingerprintsRead.mock.calls[0]![0]
      .query as Record<string, unknown>;
    expect("fingerprint" in query).toBe(false);
    expect(groupFinds[0]!["fingerprint"]).toEqual(new Includes(["fp-1"]));
  });

  test("a monitor that keeps no type has no new exception: the counted ones are listed", async () => {
    groups = [group(1, { message: "counted", firstSeenAt: MINUTE_AGO })];
    occurrences = occur("fp-1", 2);

    const items: Array<JSONObject> = await listed(
      check({
        config: { exceptionTypes: ["ANR"], excludedExceptionTypes: ["ANR"] },
      }),
      [CheckOn.NewExceptionCount],
    );

    // No group query was made for new ones; the list is the counted one.
    expect(
      groupFinds.filter((query: Record<string, unknown>) => {
        return "firstSeenAt" in query;
      }),
    ).toEqual([]);
    expect(typesAndCounts(items)).toEqual([["counted", 2]]);
  });
});

describe("merged and resolved exceptions", () => {
  test("an exception merged into another counts as the one it was merged into, once", async () => {
    groups = [
      group(1, { message: "survivor" }),
      group(2, { message: "merged", mergedInto: id(1) }),
      group(3, { message: "alone" }),
    ];
    occurrences = [
      ...occur("fp-1", 2),
      ...occur("fp-2", 3),
      ...occur("fp-3", 4),
    ];

    const items: Array<JSONObject> = await listed(check());

    expect(typesAndCounts(items)).toEqual([
      ["survivor", 5],
      ["alone", 4],
    ]);
  });

  test("a resolved exception merged into an open one stays left out of its count, as the monitor left it out", async () => {
    groups = [
      group(1, { message: "survivor" }),
      group(2, { message: "merged, resolved", mergedInto: id(1) }),
    ];
    occurrences = [...occur("fp-1", 2), ...occur("fp-2", 3)];

    const items: Array<JSONObject> = await listed(
      check({ excludedFingerprints: ["fp-2"] }),
    );

    expect(typesAndCounts(items)).toEqual([["survivor", 2]]);

    // Counted by the monitor's own query, the left-out fingerprints asked for no more.
    const tally: { query: Record<string, unknown> } = countCalls[1]!;
    expect(valuesOf(tally.query["fingerprint"])).toEqual(["fp-1"]);
    expect(tally.query["time"]).toEqual(new InBetween(WINDOW_START, UNTIL));
  });

  /*
   * #12264: a window holding more left-out exceptions than a read names
   * (WINDOW_FINGERPRINT_LIST_LIMIT) counts with a query that names only
   * some of them: the rest are still left out of the list.
   */
  test("a resolved exception the count query did not name is still not listed", async () => {
    groups = [
      group(1, { message: "open" }),
      group(2, { message: "resolved, the most frequent" }),
    ];
    occurrences = [...occur("fp-1", 2), ...occur("fp-2", 5)];

    const answer: ExceptionMonitorResponse = {
      projectId: PROJECT_ID,
      monitorId: ObjectID.generate(),
      exceptionCount: 2,
      exceptionQuery: {},
    };

    ExceptionMonitorTemplateExceptions.register(answer, {
      projectId: PROJECT_ID,
      config: config(),
      countQuery: {
        projectId: PROJECT_ID,
        time: new InBetween(WINDOW_START, UNTIL),
      },
      excluded: ExceptionMonitorExclusion.of(["fp-2"]),
      windowCounts: windowCountsOf(occurrences),
      evaluateUntil: UNTIL,
    });

    expect(typesAndCounts(await listed(answer))).toEqual([["open", 2]]);
  });
});

describe("one project's exceptions only", () => {
  test("another project's exception that shares a fingerprint is never read, counted or named", async () => {
    groups = [
      group(1, { message: "ours" }),
      group(9, {
        projectId: OTHER_PROJECT_ID,
        fingerprint: "fp-1",
        message: "theirs",
      }),
    ];
    occurrences = [
      ...occur("fp-1", 2),
      ...occur("fp-1", 40, { projectId: OTHER_PROJECT_ID }),
    ];

    const items: Array<JSONObject> = await listed(check());

    expect(typesAndCounts(items)).toEqual([["ours", 2]]);
    expect(items[0]!["url"]).toBe(
      `${DASHBOARD}/${PROJECT_ID.toString()}/exceptions/${id(1)}`,
    );

    for (const call of countCalls) {
      expect(call.query["projectId"]).toBe(PROJECT_ID);
    }

    for (const query of groupFinds) {
      expect(query["projectId"]).toBe(PROJECT_ID);
    }

    for (const lookup of [...fingerprintLookups, ...nameLookups]) {
      expect(lookup.projectId).toBe(PROJECT_ID);
    }
  });
});

describe("when the exceptions are read", () => {
  test("never for a check nothing registered: any other monitor, or none", async () => {
    const answer: ExceptionMonitorResponse = {
      projectId: PROJECT_ID,
      monitorId: ObjectID.generate(),
      exceptionCount: 3,
      exceptionQuery: {},
    };

    expect(await listed(answer)).toEqual([]);
    expect(await listed(undefined)).toEqual([]);
    expect(countCalls).toEqual([]);
  });

  test("never when no template of the record names {{exceptions}}", async () => {
    groups = [group(1)];
    occurrences = occur("fp-1", 3);

    expect(
      await listed(
        check(),
        [CheckOn.ExceptionCount],
        [
          "{{exceptionCount}} exceptions in {{monitorName}}",
          "Exceptions keep happening.",
          undefined,
        ],
      ),
    ).toEqual([]);
    expect(countCalls).toEqual([]);
    expect(groupFinds).toEqual([]);
  });

  test("when a description or remediation notes name them, as well as a title", async () => {
    groups = [group(1)];
    occurrences = occur("fp-1", 3);

    expect(
      await listed(
        check(),
        [CheckOn.ExceptionCount],
        ["Exceptions", undefined, "{{#each exceptions}}- {{url}}\n{{/each}}"],
      ),
    ).toHaveLength(1);
  });

  test("once for every record of the check: its incident and its alert read the same list", async () => {
    groups = [group(1), group(2)];
    occurrences = [...occur("fp-1", 3), ...occur("fp-2", 1)];

    const answer: ExceptionMonitorResponse = check();
    const forIncident: Array<JSONObject> = await listed(answer);
    const callsAfterOne: number = countCalls.length;
    const forAlert: Array<JSONObject> = await listed(answer);

    expect(forAlert).toEqual(forIncident);
    expect(countCalls.length).toBe(callsAfterOne);

    // A record's list is its own: changing it changes no other.
    forIncident[0]!["message"] = "changed";
    expect((await listed(answer))[0]!["message"]).not.toBe("changed");
  });

  test("again for the next check, which counts its own window", async () => {
    groups = [group(1)];
    occurrences = occur("fp-1", 3);

    await listed(check());
    const callsAfterOne: number = countCalls.length;

    occurrences = occur("fp-1", 4);

    expect(typesAndCounts(await listed(check()))).toEqual([
      [groups[0]!.message, 4],
    ]);
    expect(countCalls.length).toBeGreaterThan(callsAfterOne);
  });

  test("a read that fails leaves the list empty, says so, and is not retried by the next record", async () => {
    groups = [group(1)];
    occurrences = occur("fp-1", 3);

    jest
      .spyOn(ExceptionInstanceService, "countPerFingerprint")
      .mockRejectedValue(new Error("Timeout exceeded: elapsed 15.0 seconds"));

    const answer: ExceptionMonitorResponse = check();

    expect(await listed(answer)).toEqual([]);
    expect(await listed(answer)).toEqual([]);
    expect(ExceptionInstanceService.countPerFingerprint).toHaveBeenCalledTimes(
      1,
    );
    expect(logger.error).toHaveBeenCalledWith(
      "Could not read the exceptions an Exceptions monitor's incident or alert names; it is opened without them.",
      { projectId: PROJECT_ID.toString() },
    );
  });
});
