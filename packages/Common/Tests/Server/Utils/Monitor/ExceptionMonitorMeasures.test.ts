import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ExceptionMonitorMeasureReader, {
  ENTITY_FINGERPRINT_LIMIT,
  ExceptionMonitorMeasures,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorMeasures";
import ExceptionLearnedBaselineUtil from "../../../../Server/Utils/Monitor/ExceptionLearnedBaseline";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorExclusion";
import ExceptionMonitorCriteria from "../../../../Server/Utils/Monitor/Criteria/ExceptionMonitorCriteria";
import MonitorCriteriaObservationBuilder from "../../../../Server/Utils/Monitor/MonitorCriteriaObservationBuilder";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import SpanService from "../../../../Server/Services/SpanService";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import logger from "../../../../Server/Utils/Logger";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import Search from "../../../../Types/BaseDatabase/Search";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
  MetricAnomalyDetectionOptions,
} from "../../../../Types/Monitor/CriteriaFilter";
import ExceptionMonitorResponse, {
  ExceptionLearnedBaseline,
} from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../../../Types/Monitor/MonitorStepExceptionMonitor";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import type { SpyInstance } from "jest-mock";

/*
 * What an Exceptions monitor reads beyond its count, with the databases
 * mocked: nothing more for a plain count; new and regressed exceptions as
 * exception groups with the monitor's filters and the window - for a
 * monitor scoped to infrastructure entities, among the groups of the
 * window's occurrences from them; the usual count as the window's own
 * occurrence query moved to the day before; and the criteria and the
 * status timeline reading each.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();
const UNTIL: Date = new Date("2026-10-30T12:00:00.000Z");

interface CountCall {
  query: Record<string, unknown>;
}

let groupCalls: Array<CountCall>;
let occurrenceCalls: Array<CountCall>;
let groupCounts: Array<number>;
let previousOccurrences: number;
// The fingerprints the window's occurrences carry, one occurrence each.
let occurrenceFingerprints: Array<string>;
// The window's reads per fingerprint (ExceptionInstanceService.countByFingerprint).
let fingerprintReads: Array<FingerprintRead>;

interface FingerprintRead {
  query: Record<string, unknown>;
  props: Record<string, unknown>;
}

// The window's occurrences per fingerprint, as the grouped read returns them.
function countsOf(fingerprints: Array<string>): Map<string, number> {
  const counts: Map<string, number> = new Map<string, number>();

  for (const fingerprint of fingerprints) {
    counts.set(fingerprint, (counts.get(fingerprint) || 0) + 1);
  }

  return counts;
}

function stepWith(checkOns: Array<CheckOn>): MonitorStep {
  const step: MonitorStep = MonitorStep.getDefaultMonitorStep({
    monitorType: MonitorType.Exceptions,
    monitorName: "Checkout",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: checkOns.map((checkOn: CheckOn) => {
      return { checkOn, filterType: FilterType.GreaterThan, value: 0 };
    }),
  };
  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data = { monitorCriteriaInstanceArray: [instance] };
  step.setMonitorCriteria(criteria);
  return step;
}

function config(
  overrides: Partial<MonitorStepExceptionMonitor> = {},
): MonitorStepExceptionMonitor {
  return {
    ...MonitorStepExceptionMonitorUtil.getDefault(),
    telemetryServiceIds: [SERVICE_ID],
    exceptionTypes: ["TypeError"],
    environments: ["production"],
    message: "cart",
    lastXSecondsOfExceptions: 300,
    ...overrides,
  };
}

async function read(
  checkOns: Array<CheckOn>,
  overrides: Partial<MonitorStepExceptionMonitor> = {},
  exceptionCount: number = 40,
  // The resolved and archived exceptions the monitor leaves out (#12264).
  excluded: Array<string> = [],
): Promise<ExceptionMonitorMeasures> {
  return await ExceptionMonitorMeasureReader.read({
    projectId: PROJECT_ID,
    monitorStep: stepWith(checkOns),
    config: config(overrides),
    countQuery: {
      projectId: PROJECT_ID,
      time: new InBetween(new Date(UNTIL.getTime() - 300000), UNTIL),
    },
    excluded: excluded.length
      ? ExceptionMonitorExclusion.of(excluded)
      : undefined,
    exceptionCount,
    evaluateUntil: UNTIL,
  });
}

beforeEach(() => {
  groupCalls = [];
  occurrenceCalls = [];
  fingerprintReads = [];
  groupCounts = [2, 1];
  previousOccurrences = 2880;
  occurrenceFingerprints = ["fp-a", "fp-b"];

  jest.spyOn(TelemetryExceptionService, "countBy").mockImplementation((async (
    args: CountCall,
  ) => {
    groupCalls.push({ query: args.query });
    return new PositiveNumber(groupCounts.shift() || 0);
  }) as never);
  jest.spyOn(ExceptionInstanceService, "countBy").mockImplementation((async (
    args: CountCall,
  ) => {
    occurrenceCalls.push({ query: args.query });
    return new PositiveNumber(previousOccurrences);
  }) as never);
  jest
    .spyOn(ExceptionInstanceService, "countByFingerprint")
    .mockImplementation((async (args: FingerprintRead) => {
      fingerprintReads.push(args);
      return countsOf(occurrenceFingerprints);
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ExceptionMonitorMeasureReader.read", () => {
  test("a plain count reads nothing more", async () => {
    expect(await read([CheckOn.ExceptionCount])).toEqual({});
    expect(groupCalls).toHaveLength(0);
    expect(occurrenceCalls).toHaveLength(0);
    expect(fingerprintReads).toHaveLength(0);
  });

  test("new exceptions: open groups first seen in the window, with the monitor's filters", async () => {
    groupCounts = [3];
    const measures: ExceptionMonitorMeasures = await read([
      CheckOn.NewExceptionCount,
    ]);

    expect(measures).toEqual({ newExceptionCount: 3 });
    expect(groupCalls).toHaveLength(1);

    const query: Record<string, unknown> = groupCalls[0]!.query;
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["primaryEntityId"]).toEqual(new Includes([SERVICE_ID]));
    expect(query["exceptionType"]).toEqual(new Includes(["TypeError"]));
    expect(query["environment"]).toEqual(new Includes(["production"]));
    expect(query["message"]).toEqual(new Search("cart"));
    expect(query["isResolved"]).toBe(false);
    expect(query["isArchived"]).toBe(false);
    expect(JSON.stringify(query["firstSeenAt"])).toContain(
      "2026-10-30T11:55:00.000Z",
    );
    expect(JSON.stringify(query["firstSeenAt"])).toContain(
      "2026-10-30T12:00:00.000Z",
    );
  });

  /*
   * #9713: the groups new exceptions are counted among carry the monitor's
   * new filters too, so App Crashes' New exceptions count only crashes.
   */
  test("unhandled only reads the groups an unhandled occurrence was filed under", async () => {
    groupCounts = [1];
    await read([CheckOn.NewExceptionCount], { unhandledOnly: true });

    expect(groupCalls[0]!.query["unhandled"]).toBe(true);
  });

  test("without it, a group's unhandled flag is not asked about", async () => {
    groupCounts = [1];
    await read([CheckOn.NewExceptionCount]);

    expect(groupCalls[0]!.query["unhandled"]).toBeUndefined();
  });

  test("types left out are kept out of the groups, and a group with no type stays in", async () => {
    groupCounts = [1];
    await read([CheckOn.NewExceptionCount], {
      exceptionTypes: [],
      excludedExceptionTypes: ["ANR", "Hang"],
    });

    // QueryHelper.notInOrNull: a Raw condition, NOT IN or IS NULL.
    const exceptionType: unknown = groupCalls[0]!.query["exceptionType"];
    expect(exceptionType).toBeDefined();
    expect(exceptionType).not.toBeInstanceOf(Includes);
    expect(JSON.stringify(exceptionType)).toContain("ANR");
    expect(JSON.stringify(exceptionType)).toContain("Hang");
  });

  test("kept types less the ones left out are the groups' types", async () => {
    groupCounts = [1];
    await read([CheckOn.NewExceptionCount], {
      exceptionTypes: ["TypeError", "ANR"],
      excludedExceptionTypes: ["ANR"],
    });

    expect(groupCalls[0]!.query["exceptionType"]).toEqual(
      new Includes(["TypeError"]),
    );
  });

  test("a monitor that keeps no type counts no new or regressed group, and reads none", async () => {
    const measures: ExceptionMonitorMeasures = await read(
      [CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount],
      { exceptionTypes: ["ANR"], excludedExceptionTypes: ["ANR"] },
    );

    expect(measures).toEqual({
      newExceptionCount: 0,
      regressedExceptionCount: 0,
    });
    expect(groupCalls).toHaveLength(0);
  });

  test("regressed exceptions: groups that came back in the window and are still open", async () => {
    groupCounts = [1];
    const measures: ExceptionMonitorMeasures = await read(
      [CheckOn.RegressedExceptionCount],
      { includeResolved: true },
    );

    expect(measures).toEqual({ regressedExceptionCount: 1 });

    const query: Record<string, unknown> = groupCalls[0]!.query;
    expect(JSON.stringify(query["regressedAt"])).toContain(
      "2026-10-30T11:55:00.000Z",
    );
    // Resolved again since: fixed, whatever the monitor counts.
    expect(query["isResolved"]).toBe(false);
  });

  test("counting resolved and archived exceptions too leaves the status out of a new-exception query", async () => {
    await read([CheckOn.NewExceptionCount], {
      includeResolved: true,
      includeArchived: true,
    });

    expect("isResolved" in groupCalls[0]!.query).toBe(false);
    expect("isArchived" in groupCalls[0]!.query).toBe(false);
  });

  test("the increase: the window's own query over the day before, per window", async () => {
    // 2880 in the day before: 10 per five minutes; 40 now is 300% above.
    const measures: ExceptionMonitorMeasures = await read([
      CheckOn.ExceptionCountIncreasePercent,
    ]);

    expect(measures).toEqual({
      exceptionCountBaseline: 10,
      exceptionCountIncreasePercent: 300,
    });
    expect(occurrenceCalls).toHaveLength(1);

    const time: InBetween<Date> = occurrenceCalls[0]!.query[
      "time"
    ] as InBetween<Date>;
    expect(new Date(time.startValue).toISOString()).toBe(
      "2026-10-29T11:55:00.000Z",
    );
    expect(new Date(time.endValue).toISOString()).toBe(
      "2026-10-30T11:55:00.000Z",
    );
    // The rest of the window's query is kept.
    expect(occurrenceCalls[0]!.query["projectId"]).toBe(PROJECT_ID);
  });

  /*
   * #11334: the check's window holds its start and not its end, so a group
   * first seen - or back - on the edge between two checks is new in one
   * check, the later, and the day before the window stops where it starts.
   */
  test("new and regressed groups: from the window's start up to its end, not included", async () => {
    groupCounts = [3, 1];

    await read([CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount]);

    for (const column of ["firstSeenAt", "regressedAt"]) {
      const call: { query: Record<string, unknown> } | undefined =
        groupCalls.find((candidate: { query: Record<string, unknown> }) => {
          return column in candidate.query;
        });

      expect(call).toBeDefined();

      const raw: {
        getSql: (alias: string) => string;
        objectLiteralParameters: Record<string, unknown>;
      } = call!.query[column] as never;
      const sql: string = raw.getSql(`"TelemetryException"."${column}"`);

      expect(sql).toContain(`"TelemetryException"."${column}" >= :`);
      expect(sql).toContain(`"TelemetryException"."${column}" < :`);
      expect(sql).not.toContain("<=");
      expect(
        Object.values(raw.objectLiteralParameters).map(
          (value: unknown): string => {
            return new Date(value as Date).toISOString();
          },
        ),
      ).toEqual(["2026-10-30T11:55:00.000Z", "2026-10-30T12:00:00.000Z"]);
    }
  });

  test("the day before the window ends where the window starts, which the window holds itself", async () => {
    await read([CheckOn.ExceptionCountIncreasePercent]);

    const time: InBetween<Date> = occurrenceCalls[0]!.query[
      "time"
    ] as InBetween<Date>;

    expect(time.includesEnd).toBe(false);
    expect(new Date(time.endValue).toISOString()).toBe(
      "2026-10-30T11:55:00.000Z",
    );
  });

  // #12264: counted per fingerprint, the resolved and archived left out of the sum.
  test("with exceptions left out, the day before is added up without them, and none is sent", async () => {
    occurrenceFingerprints = [
      ...new Array<string>(2000).fill("fp-a"),
      ...new Array<string>(880).fill("fp-b"),
      ...new Array<string>(500).fill("resolved-x"),
    ];

    const measures: ExceptionMonitorMeasures = await read(
      [CheckOn.ExceptionCountIncreasePercent],
      {},
      40,
      ["resolved-x"],
    );

    // 2880 kept in the day before: 10 per five minutes, as without them.
    expect(measures).toEqual({
      exceptionCountBaseline: 10,
      exceptionCountIncreasePercent: 300,
    });
    expect(occurrenceCalls).toHaveLength(0);
    expect(fingerprintReads).toHaveLength(1);

    const query: Record<string, unknown> = fingerprintReads[0]!.query;
    expect("fingerprint" in query).toBe(false);
    const time: InBetween<Date> = query["time"] as InBetween<Date>;
    expect(new Date(time.startValue).toISOString()).toBe(
      "2026-10-29T11:55:00.000Z",
    );
    expect(new Date(time.endValue).toISOString()).toBe(
      "2026-10-30T11:55:00.000Z",
    );
  });

  test("all three, read together", async () => {
    groupCounts = [2, 1];
    const measures: ExceptionMonitorMeasures = await read([
      CheckOn.NewExceptionCount,
      CheckOn.RegressedExceptionCount,
      CheckOn.ExceptionCountIncreasePercent,
    ]);

    expect(measures.newExceptionCount).toBe(2);
    expect(measures.regressedExceptionCount).toBe(1);
    expect(measures.exceptionCountIncreasePercent).toBe(300);
  });
});

/*
 * THE INFRASTRUCTURE ENTITY FILTER.
 *
 * An entity is a property of each occurrence, not of the exception group.
 * So a monitor scoped to entities counts the new and regressed exceptions
 * among the groups of the occurrences it counts in its window: their
 * fingerprints are read from ClickHouse first, and only those groups are
 * counted in Postgres. A monitor without the filter reads exactly what it
 * did before.
 */
/*
 * #9716: the share of the window's sessions a matching exception happened
 * in - a mobile app's crash rate with a crash's filters - and the sessions:
 * two grouped counts (count DISTINCT sessionId), the spans' of the
 * monitor's services and the monitor's own occurrences'.
 */
describe("the sessions a share is taken of", () => {
  interface SessionCountCall {
    query: Record<string, unknown>;
    groupBy: unknown;
  }

  let spanSessionReads: Array<SessionCountCall>;
  let exceptionSessionReads: Array<SessionCountCall>;
  let spanSessions: number;
  let exceptionSessions: number;

  beforeEach(() => {
    spanSessionReads = [];
    exceptionSessionReads = [];
    spanSessions = 400;
    exceptionSessions = 6;

    jest.spyOn(SpanService, "countBy").mockImplementation((async (args: {
      query: Record<string, unknown>;
      groupBy: unknown;
    }) => {
      spanSessionReads.push({ query: args.query, groupBy: args.groupBy });
      return new PositiveNumber(spanSessions);
    }) as never);

    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (args: {
        query: Record<string, unknown>;
        groupBy: unknown;
      }) => {
        if (args.groupBy) {
          exceptionSessionReads.push({
            query: args.query,
            groupBy: args.groupBy,
          });
          return new PositiveNumber(exceptionSessions);
        }

        occurrenceCalls.push({ query: args.query });
        return new PositiveNumber(previousOccurrences);
      }) as never);
  });

  const windowOf: (query: Record<string, unknown>) => string = (
    query: Record<string, unknown>,
  ): string => {
    return JSON.stringify(query["startTime"] || query["time"]);
  };

  test("a plain count reads no session", async () => {
    await read([CheckOn.ExceptionCount, CheckOn.NewExceptionCount]);

    expect(spanSessionReads).toHaveLength(0);
    expect(exceptionSessionReads).toHaveLength(0);
  });

  test("the share: sessions with a matching exception over the window's sessions", async () => {
    const measures: ExceptionMonitorMeasures = await read([
      CheckOn.SessionsWithExceptionsPercent,
    ]);

    expect(measures).toEqual({
      sessionCount: 400,
      sessionsWithExceptionsCount: 6,
      sessionsWithExceptionsPercent: 1.5,
    });
  });

  test("the sessions alone read the same two counts", async () => {
    expect(await read([CheckOn.SessionCount])).toEqual({
      sessionCount: 400,
      sessionsWithExceptionsCount: 6,
      sessionsWithExceptionsPercent: 1.5,
    });
  });

  test("the window's sessions are the distinct session ids of the services' spans in the monitor's window", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent]);

    expect(spanSessionReads).toHaveLength(1);

    const { query, groupBy } = spanSessionReads[0]!;

    expect(groupBy).toEqual({ sessionId: true });
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["primaryEntityId"]).toEqual(new Includes([SERVICE_ID]));
    // A span that names no session is none.
    expect(query["sessionId"]).toEqual(new NotEqual(""));
    expect(windowOf(query)).toContain("2026-10-30T11:55:00.000Z");
    expect(windowOf(query)).toContain("2026-10-30T12:00:00.000Z");
    // A span has no exception type, message or environment.
    expect(query["exceptionType"]).toBeUndefined();
    expect(query["message"]).toBeUndefined();
    expect(query["environment"]).toBeUndefined();
  });

  test("both session counts read the check's window, its end left out", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent]);

    const spanWindow: InBetween<Date> = spanSessionReads[0]!.query[
      "startTime"
    ] as InBetween<Date>;
    const exceptionWindow: InBetween<Date> = exceptionSessionReads[0]!.query[
      "time"
    ] as InBetween<Date>;

    for (const window of [spanWindow, exceptionWindow]) {
      expect(window).toBeInstanceOf(InBetween);
      expect(window.includesEnd).toBe(false);
      expect(new Date(window.startValue).toISOString()).toBe(
        "2026-10-30T11:55:00.000Z",
      );
      expect(new Date(window.endValue).toISOString()).toBe(
        "2026-10-30T12:00:00.000Z",
      );
    }
  });

  test("the sessions with an exception are the monitor's own occurrences', every filter with them", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent], {
      unhandledOnly: true,
      excludedExceptionTypes: ["ANR", "Hang"],
      exceptionTypes: [],
    });

    expect(exceptionSessionReads).toHaveLength(1);

    const { query, groupBy } = exceptionSessionReads[0]!;

    expect(groupBy).toEqual({ sessionId: true });
    expect(query["sessionId"]).toEqual(new NotEqual(""));
    expect(windowOf(query)).toContain("2026-10-30T11:55:00.000Z");
    expect(windowOf(query)).toContain("2026-10-30T12:00:00.000Z");
  });

  test("an entity filter scopes the spans' sessions as it does the exceptions", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent], {
      entityKeys: ["k8s.pod:checkout-1"],
    });

    expect(spanSessionReads[0]!.query["entityKeys"]).toEqual(
      new Includes(["k8s.pod:checkout-1"]),
    );
  });

  test("a monitor of every service counts every span's session", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent], {
      telemetryServiceIds: [],
    });

    expect(spanSessionReads[0]!.query["primaryEntityId"]).toBeUndefined();
  });

  test("no session in the window: the share is unknown, not 0%", async () => {
    spanSessions = 0;
    exceptionSessions = 3;

    expect(await read([CheckOn.SessionsWithExceptionsPercent])).toEqual({
      sessionCount: 0,
      sessionsWithExceptionsCount: 0,
      sessionsWithExceptionsPercent: null,
    });
  });

  test("sessions only an exception named never take the share past 100%", async () => {
    spanSessions = 4;
    exceptionSessions = 9;

    expect(await read([CheckOn.SessionsWithExceptionsPercent])).toEqual({
      sessionCount: 4,
      sessionsWithExceptionsCount: 4,
      sessionsWithExceptionsPercent: 100,
    });
  });

  /*
   * #12264: distinct sessions cannot be added up per fingerprint, so their
   * read leaves out the resolved and archived exceptions the window holds -
   * a few at most - and never the project's whole list.
   */
  test("the sessions with an exception leave out only the resolved and archived the window holds", async () => {
    occurrenceFingerprints = ["fp-a", "resolved-b", "fp-c", "resolved-a"];

    await read([CheckOn.SessionsWithExceptionsPercent], {}, 40, [
      "resolved-a",
      "resolved-b",
      "resolved-elsewhere",
    ]);

    expect(fingerprintReads).toHaveLength(1);
    expect(exceptionSessionReads[0]!.query["fingerprint"]).toEqual(
      new IncludesNone(["resolved-a", "resolved-b"]),
    );
    // The window's sessions are the spans': nothing is left out of them.
    expect("fingerprint" in spanSessionReads[0]!.query).toBe(false);
  });

  test("none of them in the window: the sessions are read as they were", async () => {
    occurrenceFingerprints = ["fp-a"];

    await read([CheckOn.SessionsWithExceptionsPercent], {}, 40, [
      "resolved-elsewhere",
    ]);

    expect("fingerprint" in exceptionSessionReads[0]!.query).toBe(false);
  });

  test("nothing left out: the window is not read per fingerprint for its sessions", async () => {
    await read([CheckOn.SessionsWithExceptionsPercent]);

    expect(fingerprintReads).toHaveLength(0);
    expect("fingerprint" in exceptionSessionReads[0]!.query).toBe(false);
  });
});

describe("the infrastructure entity filter on new and regressed exceptions", () => {
  const HOST: string = "host:web-1";

  /*
   * The window's own occurrence query, as the worker builds it: the
   * resolved and archived exceptions it leaves out go with it, not in it
   * (#12264).
   */
  function countQueryOf(
    overrides: Partial<MonitorStepExceptionMonitor>,
  ): Record<string, unknown> {
    return {
      ...MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
        config(overrides),
        UNTIL,
      ),
      projectId: PROJECT_ID,
    };
  }

  async function readScoped(
    checkOns: Array<CheckOn>,
    overrides: Partial<MonitorStepExceptionMonitor> = { entityKeys: [HOST] },
    windowCounts?: Map<string, number>,
  ): Promise<ExceptionMonitorMeasures> {
    return await ExceptionMonitorMeasureReader.read({
      projectId: PROJECT_ID,
      monitorStep: stepWith(checkOns),
      config: config(overrides),
      countQuery: countQueryOf(overrides),
      excluded: ExceptionMonitorExclusion.of(["resolved-fp"]),
      windowCounts,
      exceptionCount: 40,
      evaluateUntil: UNTIL,
    });
  }

  test("without one, nothing more is read and the groups are queried as before", async () => {
    for (const entityKeys of [undefined, []]) {
      groupCalls = [];
      groupCounts = [3, 1];

      expect(
        await readScoped(
          [CheckOn.NewExceptionCount, CheckOn.RegressedExceptionCount],
          { entityKeys },
        ),
      ).toEqual({ newExceptionCount: 3, regressedExceptionCount: 1 });

      for (const call of groupCalls) {
        expect("fingerprint" in call.query).toBe(false);
      }
    }

    expect(fingerprintReads).toHaveLength(0);
  });

  test("new exceptions are counted among the groups of the window's occurrences from the entities", async () => {
    groupCounts = [1];

    expect(await readScoped([CheckOn.NewExceptionCount])).toEqual({
      newExceptionCount: 1,
    });

    expect(groupCalls).toHaveLength(1);
    const query: Record<string, unknown> = groupCalls[0]!.query;
    expect(query["fingerprint"]).toEqual(new Includes(["fp-a", "fp-b"]));
    // The rest of the group query is what it was.
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["primaryEntityId"]).toEqual(new Includes([SERVICE_ID]));
    expect(query["exceptionType"]).toEqual(new Includes(["TypeError"]));
    expect(query["isResolved"]).toBe(false);
    expect(query["isArchived"]).toBe(false);
    expect(JSON.stringify(query["firstSeenAt"])).toContain(
      "2026-10-30T11:55:00.000Z",
    );
  });

  test("the fingerprints are the occurrences the monitor counts in its window, each once, read as root", async () => {
    await readScoped([CheckOn.NewExceptionCount]);

    expect(fingerprintReads).toHaveLength(1);
    const read: FingerprintRead = fingerprintReads[0]!;
    const query: Record<string, unknown> = read.query;

    // The window's own occurrence query: its entities with every other filter.
    expect(query["projectId"]).toBe(PROJECT_ID);
    expect(query["entityKeys"]).toEqual(new Includes([HOST]));
    expect(query["primaryEntityId"]).toEqual(new Includes([SERVICE_ID]));
    expect(query["environment"]).toEqual(new Includes(["production"]));
    expect(query["exceptionType"]).toEqual(new Includes(["TypeError"]));
    expect(query["message"]).toEqual(new Search("cart"));
    // The resolved and archived are left out of what comes back, not sent.
    expect("fingerprint" in query).toBe(false);

    const time: InBetween<Date> = query["time"] as InBetween<Date>;
    expect(new Date(time.startValue).toISOString()).toBe(
      "2026-10-30T11:55:00.000Z",
    );
    expect(new Date(time.endValue).toISOString()).toBe(
      "2026-10-30T12:00:00.000Z",
    );

    // Every fingerprint, counted: no limit to the read itself.
    expect(Object.keys(read).sort()).toEqual(["props", "query"]);
    expect(read.props).toEqual({ isRoot: true });
  });

  test("the fingerprints are read over the check's window, its end left out", async () => {
    await ExceptionMonitorMeasureReader.read({
      projectId: PROJECT_ID,
      monitorStep: stepWith([CheckOn.NewExceptionCount]),
      config: config({ entityKeys: [HOST] }),
      countQuery: { projectId: PROJECT_ID, entityKeys: new Includes([HOST]) },
      exceptionCount: 0,
      evaluateUntil: UNTIL,
    });

    const time: InBetween<Date> = fingerprintReads[0]!.query[
      "time"
    ] as InBetween<Date>;

    expect(time.includesEnd).toBe(false);
    expect(new Date(time.endValue).toISOString()).toBe(UNTIL.toISOString());
  });

  test("the window is the monitor's own, whatever time the count query carries", async () => {
    await ExceptionMonitorMeasureReader.read({
      projectId: PROJECT_ID,
      monitorStep: stepWith([CheckOn.NewExceptionCount]),
      config: config({ entityKeys: [HOST], lastXSecondsOfExceptions: 600 }),
      // A count query without a window: the read still keeps to the monitor's.
      countQuery: { projectId: PROJECT_ID, entityKeys: new Includes([HOST]) },
      exceptionCount: 0,
      evaluateUntil: UNTIL,
    });

    const time: InBetween<Date> = fingerprintReads[0]!.query[
      "time"
    ] as InBetween<Date>;
    expect(new Date(time.startValue).toISOString()).toBe(
      "2026-10-30T11:50:00.000Z",
    );
    expect(new Date(time.endValue).toISOString()).toBe(
      "2026-10-30T12:00:00.000Z",
    );
  });

  test("regressed exceptions too, from the same one read", async () => {
    groupCounts = [2, 1];

    expect(
      await readScoped([
        CheckOn.NewExceptionCount,
        CheckOn.RegressedExceptionCount,
      ]),
    ).toEqual({ newExceptionCount: 2, regressedExceptionCount: 1 });

    expect(fingerprintReads).toHaveLength(1);
    expect(groupCalls).toHaveLength(2);

    const regressed: Record<string, unknown> = groupCalls.find(
      (call: CountCall): boolean => {
        return "regressedAt" in call.query;
      },
    )!.query;
    expect(regressed["fingerprint"]).toEqual(new Includes(["fp-a", "fp-b"]));
    expect(regressed["isResolved"]).toBe(false);
  });

  test("no occurrence from the entities in the window: none new, none regressed, and no group is read", async () => {
    occurrenceFingerprints = [];

    expect(
      await readScoped([
        CheckOn.NewExceptionCount,
        CheckOn.RegressedExceptionCount,
      ]),
    ).toEqual({ newExceptionCount: 0, regressedExceptionCount: 0 });
    expect(groupCalls).toHaveLength(0);
  });

  test("a fingerprint read twice, or blank, is asked about once", async () => {
    occurrenceFingerprints = ["fp-a", "", "fp-a", "fp-c"];

    await readScoped([CheckOn.NewExceptionCount]);

    expect(groupCalls[0]!.query["fingerprint"]).toEqual(
      new Includes(["fp-a", "fp-c"]),
    );
  });

  // #12264: left out of what the window read, as its count leaves them out.
  test("a resolved or archived exception the window holds is not counted among", async () => {
    occurrenceFingerprints = ["fp-a", "resolved-fp", "fp-b", "resolved-fp"];
    groupCounts = [2, 1];

    await readScoped([
      CheckOn.NewExceptionCount,
      CheckOn.RegressedExceptionCount,
    ]);

    expect(groupCalls).toHaveLength(2);

    for (const call of groupCalls) {
      expect(call.query["fingerprint"]).toEqual(new Includes(["fp-a", "fp-b"]));
    }
  });

  test("only resolved or archived exceptions in the window: none new, none regressed, no group read", async () => {
    occurrenceFingerprints = ["resolved-fp"];

    expect(
      await readScoped([
        CheckOn.NewExceptionCount,
        CheckOn.RegressedExceptionCount,
      ]),
    ).toEqual({ newExceptionCount: 0, regressedExceptionCount: 0 });
    expect(groupCalls).toHaveLength(0);
  });

  test("the count's own read per fingerprint is used: the window is not read again", async () => {
    groupCounts = [1];

    const measures: ExceptionMonitorMeasures = await readScoped(
      [CheckOn.NewExceptionCount],
      { entityKeys: [HOST] },
      new Map<string, number>([
        ["fp-z", 4],
        ["resolved-fp", 9],
        ["fp-y", 1],
      ]),
    );

    expect(measures).toEqual({ newExceptionCount: 1 });
    expect(fingerprintReads).toHaveLength(0);
    expect(groupCalls[0]!.query["fingerprint"]).toEqual(
      new Includes(["fp-y", "fp-z"]),
    );
  });

  test("the usual count is the window's count moved back, the entities with it, and reads no window fingerprints", async () => {
    // The day before: 2880 kept, 10 per five minutes, and a resolved one.
    occurrenceFingerprints = [
      ...new Array<string>(2880).fill("fp-a"),
      "resolved-fp",
    ];

    const measures: ExceptionMonitorMeasures = await readScoped([
      CheckOn.ExceptionCountIncreasePercent,
    ]);

    expect(measures.exceptionCountIncreasePercent).toBe(300);
    // One read, the day before's: per fingerprint, the resolved left out of the sum.
    expect(fingerprintReads).toHaveLength(1);

    const query: Record<string, unknown> = fingerprintReads[0]!.query;
    expect(query["entityKeys"]).toEqual(new Includes([HOST]));
    expect("fingerprint" in query).toBe(false);
    expect(
      new Date((query["time"] as InBetween<Date>).endValue).toISOString(),
    ).toBe("2026-10-30T11:55:00.000Z");
  });

  test("nothing left out, the usual count is one count of the day before, as it was", async () => {
    const measures: ExceptionMonitorMeasures =
      await ExceptionMonitorMeasureReader.read({
        projectId: PROJECT_ID,
        monitorStep: stepWith([CheckOn.ExceptionCountIncreasePercent]),
        config: config({ entityKeys: [HOST] }),
        countQuery: countQueryOf({ entityKeys: [HOST] }),
        exceptionCount: 40,
        evaluateUntil: UNTIL,
      });

    expect(measures.exceptionCountIncreasePercent).toBe(300);
    expect(fingerprintReads).toHaveLength(0);
    expect(occurrenceCalls[0]!.query["entityKeys"]).toEqual(
      new Includes([HOST]),
    );
  });

  test("past the limit it says so, and counts among the first fingerprints, in order", async () => {
    occurrenceFingerprints = Array.from(
      { length: ENTITY_FINGERPRINT_LIMIT + 1 },
      (_value: unknown, index: number): string => {
        return `fp-${String(index).padStart(5, "0")}`;
      },
    ).reverse();
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined as never;
      });

    await readScoped([CheckOn.NewExceptionCount]);

    expect(warn).toHaveBeenCalledTimes(1);
    const counted: Array<string> = (
      groupCalls[0]!.query["fingerprint"] as Includes
    ).values as Array<string>;
    expect(counted).toHaveLength(ENTITY_FINGERPRINT_LIMIT);
    expect(counted[0]).toBe("fp-00000");
    expect(counted[ENTITY_FINGERPRINT_LIMIT - 1]).toBe(
      `fp-${String(ENTITY_FINGERPRINT_LIMIT - 1).padStart(5, "0")}`,
    );
  });

  test("at the limit, every fingerprint is counted among, and it says nothing", async () => {
    occurrenceFingerprints = Array.from(
      { length: ENTITY_FINGERPRINT_LIMIT },
      (_value: unknown, index: number): string => {
        return `fp-${index}`;
      },
    );
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined as never;
      });

    await readScoped([CheckOn.NewExceptionCount]);

    expect(warn).not.toHaveBeenCalled();
    expect(
      (groupCalls[0]!.query["fingerprint"] as Includes).values,
    ).toHaveLength(ENTITY_FINGERPRINT_LIMIT);
  });

  test("below the limit it says nothing", async () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined as never;
      });

    await readScoped([CheckOn.NewExceptionCount]);

    expect(warn).not.toHaveBeenCalled();
  });

  test("a read that fails fails the measure, as the window's own count would", async () => {
    jest
      .spyOn(ExceptionInstanceService, "countByFingerprint")
      .mockRejectedValue(new Error("ClickHouse is away") as never);

    await expect(readScoped([CheckOn.NewExceptionCount])).rejects.toThrow(
      "ClickHouse is away",
    );
    expect(groupCalls).toHaveLength(0);
  });
});

/*
 * A SEEDED SWEEP: random projects of exception groups and their
 * occurrences, on random hosts and services, at random times around the
 * window, some resolved, regressed or archived; and random monitors, with
 * or without an entity filter. Both databases are played by the world: the
 * occurrence read keeps the occurrences its query names (project, window,
 * services, entities, the resolved and archived left out), and the group
 * count the groups its query names. Whatever the shape, each monitor reads
 * the new and regressed exceptions a model of every group and occurrence
 * says it should.
 */
describe("a seeded sweep of entity-scoped and unscoped monitors", () => {
  interface Group {
    fingerprint: string;
    serviceId: ObjectID;
    firstSeenAt: Date;
    regressedAt: Date | null;
    isResolved: boolean;
    isArchived: boolean;
  }

  interface Occurrence {
    fingerprint: string;
    serviceId: ObjectID;
    entityKeys: Array<string>;
    time: Date;
  }

  const SERVICES: Array<ObjectID> = [
    new ObjectID("70000000-0000-4000-8000-000000000001"),
    new ObjectID("70000000-0000-4000-8000-000000000002"),
  ];
  const HOSTS: Array<string> = ["host:a", "host:b", "host:c", "pod:d"];

  // The two dates of a Raw "between" condition (QueryHelper.inBetween).
  function windowOf(condition: unknown): [number, number] {
    const values: Array<unknown> = Object.values(
      (condition as { objectLiteralParameters: Record<string, unknown> })
        .objectLiteralParameters,
    );

    return [
      new Date(values[0] as Date).getTime(),
      new Date(values[1] as Date).getTime(),
    ];
  }

  function within(value: Date | null, window: [number, number]): boolean {
    return (
      value !== null &&
      value.getTime() >= window[0] &&
      value.getTime() <= window[1]
    );
  }

  function idsOf(values: unknown): Array<string> {
    return ((values as Includes).values as Array<unknown>).map(
      (value: unknown): string => {
        return String(value);
      },
    );
  }

  test("every monitor counts what the model says", async () => {
    const random: SeededRandom = seededRandom(5440);
    const minute: number = 60 * 1000;
    // How often the sweep met the cases it is for, so it cannot pass on nothing.
    let scopedRounds: number = 0;
    let narrowedRounds: number = 0;
    let countedRounds: number = 0;

    for (let round: number = 0; round < 300; round++) {
      const at: (minutesAgo: number) => Date = (minutesAgo: number): Date => {
        return new Date(UNTIL.getTime() - minutesAgo * minute);
      };

      const groups: Array<Group> = [];
      const occurrences: Array<Occurrence> = [];
      const groupCount: number = 1 + random(10);

      for (let index: number = 0; index < groupCount; index++) {
        const isResolved: boolean = random(4) === 0;
        const group: Group = {
          fingerprint: `fp-${round}-${index}`,
          serviceId: SERVICES[random(SERVICES.length)]!,
          // Up to an hour ago: before, at the edges of, and inside the window.
          firstSeenAt: at(random(61)),
          regressedAt: random(3) === 0 ? at(random(61)) : null,
          isResolved,
          isArchived: random(6) === 0,
        };
        groups.push(group);

        const occurrenceCount: number = random(4);

        for (let draw: number = 0; draw < occurrenceCount; draw++) {
          const hosts: Array<string> = HOSTS.filter((): boolean => {
            return random(3) === 0;
          });
          occurrences.push({
            fingerprint: group.fingerprint,
            serviceId: group.serviceId,
            entityKeys: hosts,
            time: at(random(61)),
          });
        }
      }

      const monitor: Partial<MonitorStepExceptionMonitor> = {
        telemetryServiceIds: random(2) === 0 ? [] : [SERVICES[random(2)]!],
        exceptionTypes: [],
        environments: [],
        message: "",
        entityKeys:
          random(3) === 0
            ? []
            : HOSTS.filter((): boolean => {
                return random(2) === 0;
              }),
        includeResolved: random(3) === 0,
        includeArchived: random(3) === 0,
        lastXSecondsOfExceptions: [60, 300, 600, 1800][random(4)]!,
      };
      const monitorConfig: MonitorStepExceptionMonitor = config(monitor);

      /*
       * The worker's count query: the window's occurrences; the resolved and
       * archived left out in-process (#12264), never sent with a read.
       */
      const excluded: Array<string> = groups
        .filter((group: Group): boolean => {
          return (
            (!monitorConfig.includeResolved && group.isResolved) ||
            (!monitorConfig.includeArchived && group.isArchived)
          );
        })
        .map((group: Group): string => {
          return group.fingerprint;
        });
      const countQuery: Record<string, unknown> = {
        ...MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
          monitorConfig,
          UNTIL,
        ),
        projectId: PROJECT_ID,
      };

      // The window's occurrences per fingerprint, of whatever its query names.
      const countsFor: (
        query: Record<string, unknown>,
      ) => Map<string, number> = (
        query: Record<string, unknown>,
      ): Map<string, number> => {
        const time: InBetween<Date> = query["time"] as InBetween<Date>;
        const kept: Array<string> = [];

        for (const occurrence of occurrences) {
          const inWindow: boolean =
            occurrence.time.getTime() >= new Date(time.startValue).getTime() &&
            occurrence.time.getTime() <= new Date(time.endValue).getTime();
          const inService: boolean =
            !query["primaryEntityId"] ||
            idsOf(query["primaryEntityId"]).includes(
              occurrence.serviceId.toString(),
            );
          const onEntity: boolean =
            !query["entityKeys"] ||
            occurrence.entityKeys.some((key: string): boolean => {
              return idsOf(query["entityKeys"]).includes(key);
            });
          const notLeftOut: boolean =
            !query["fingerprint"] ||
            !(
              (query["fingerprint"] as IncludesNone).values as Array<string>
            ).includes(occurrence.fingerprint);

          if (inWindow && inService && onEntity && notLeftOut) {
            kept.push(occurrence.fingerprint);
          }
        }

        return countsOf(kept);
      };

      const reads: Array<Record<string, unknown>> = [];

      jest
        .spyOn(ExceptionInstanceService, "countByFingerprint")
        .mockImplementation((async (args: FingerprintRead) => {
          reads.push(args.query);
          return countsFor(args.query);
        }) as never);

      jest
        .spyOn(TelemetryExceptionService, "countBy")
        .mockImplementation((async (args: CountCall) => {
          const query: Record<string, unknown> = args.query;

          const counted: Array<Group> = groups.filter(
            (group: Group): boolean => {
              return (
                query["projectId"] === PROJECT_ID &&
                (!query["primaryEntityId"] ||
                  idsOf(query["primaryEntityId"]).includes(
                    group.serviceId.toString(),
                  )) &&
                (query["isResolved"] === undefined ||
                  group.isResolved === query["isResolved"]) &&
                (query["isArchived"] === undefined ||
                  group.isArchived === query["isArchived"]) &&
                (!query["fingerprint"] ||
                  idsOf(query["fingerprint"]).includes(group.fingerprint)) &&
                (!query["firstSeenAt"] ||
                  within(group.firstSeenAt, windowOf(query["firstSeenAt"]))) &&
                (!query["regressedAt"] ||
                  within(group.regressedAt, windowOf(query["regressedAt"])))
              );
            },
          );

          return new PositiveNumber(counted.length);
        }) as never);

      // Every other round, the worker's own read of the window comes with it.
      const givesWindowCounts: boolean = round % 2 === 0;

      const measures: ExceptionMonitorMeasures =
        await ExceptionMonitorMeasureReader.read({
          projectId: PROJECT_ID,
          monitorStep: stepWith([
            CheckOn.NewExceptionCount,
            CheckOn.RegressedExceptionCount,
          ]),
          config: monitorConfig,
          countQuery,
          excluded: ExceptionMonitorExclusion.of(excluded),
          windowCounts: givesWindowCounts ? countsFor(countQuery) : undefined,
          exceptionCount: 0,
          evaluateUntil: UNTIL,
        });

      // No read names a fingerprint to leave out, and the window is read at most once.
      for (const query of reads) {
        expect(query["fingerprint"]).toBeUndefined();
      }

      expect(reads.length).toBeLessThanOrEqual(givesWindowCounts ? 0 : 1);

      // The model.
      const window: [number, number] = [
        UNTIL.getTime() - monitorConfig.lastXSecondsOfExceptions * 1000,
        UNTIL.getTime(),
      ];
      const scoped: boolean = (monitorConfig.entityKeys || []).length > 0;
      const reached: Set<string> = new Set(
        occurrences
          .filter((occurrence: Occurrence): boolean => {
            return (
              within(occurrence.time, window) &&
              (monitorConfig.telemetryServiceIds.length === 0 ||
                monitorConfig.telemetryServiceIds
                  .map((id: ObjectID): string => {
                    return id.toString();
                  })
                  .includes(occurrence.serviceId.toString())) &&
              occurrence.entityKeys.some((key: string): boolean => {
                return (monitorConfig.entityKeys || []).includes(key);
              }) &&
              !excluded.includes(occurrence.fingerprint)
            );
          })
          .map((occurrence: Occurrence): string => {
            return occurrence.fingerprint;
          }),
      );
      const candidates: Array<Group> = groups.filter(
        (group: Group): boolean => {
          return (
            (monitorConfig.telemetryServiceIds.length === 0 ||
              monitorConfig.telemetryServiceIds[0]!.toString() ===
                group.serviceId.toString()) &&
            (monitorConfig.includeResolved || !group.isResolved) &&
            (monitorConfig.includeArchived || !group.isArchived) &&
            (!scoped || reached.has(group.fingerprint))
          );
        },
      );

      const expected: ExceptionMonitorMeasures = {
        newExceptionCount: candidates.filter((group: Group): boolean => {
          return within(group.firstSeenAt, window);
        }).length,
        regressedExceptionCount: candidates.filter((group: Group): boolean => {
          return within(group.regressedAt, window) && !group.isResolved;
        }).length,
      };

      expect({ round, measures }).toEqual({ round, measures: expected });

      // What the same monitor would count without its entity filter.
      const unscoped: number = groups.filter((group: Group): boolean => {
        return (
          (monitorConfig.telemetryServiceIds.length === 0 ||
            monitorConfig.telemetryServiceIds[0]!.toString() ===
              group.serviceId.toString()) &&
          (monitorConfig.includeResolved || !group.isResolved) &&
          (monitorConfig.includeArchived || !group.isArchived) &&
          within(group.firstSeenAt, window)
        );
      }).length;

      scopedRounds += scoped ? 1 : 0;
      narrowedRounds +=
        scoped && expected.newExceptionCount! < unscoped ? 1 : 0;
      countedRounds +=
        expected.newExceptionCount! + expected.regressedExceptionCount! > 0
          ? 1
          : 0;

      jest.restoreAllMocks();
    }

    expect(scopedRounds).toBeGreaterThan(100);
    expect(narrowedRounds).toBeGreaterThan(20);
    expect(countedRounds).toBeGreaterThan(50);
  });
});

describe("the criteria and the status timeline", () => {
  function response(
    overrides: Partial<ExceptionMonitorResponse> = {},
  ): ExceptionMonitorResponse {
    return {
      projectId: PROJECT_ID,
      exceptionCount: 40,
      exceptionQuery: {},
      monitorId: ObjectID.generate(),
      newExceptionCount: 2,
      regressedExceptionCount: 1,
      exceptionCountBaseline: 10,
      exceptionCountIncreasePercent: 300,
      ...overrides,
    };
  }

  function filter(checkOn: CheckOn, value: number): CriteriaFilter {
    return { checkOn, filterType: FilterType.GreaterThan, value };
  }

  test.each([
    [CheckOn.ExceptionCount, 39, true],
    [CheckOn.NewExceptionCount, 0, true],
    [CheckOn.NewExceptionCount, 2, false],
    [CheckOn.RegressedExceptionCount, 0, true],
    [CheckOn.ExceptionCountIncreasePercent, 200, true],
    [CheckOn.ExceptionCountIncreasePercent, 300, false],
  ])(
    "%s greater than %s matches: %s",
    async (checkOn: CheckOn, value: number, matches: boolean) => {
      const message: string | null =
        await ExceptionMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: response(),
          criteriaFilter: filter(checkOn, value),
        });

      expect(Boolean(message)).toBe(matches);
    },
  );

  test("a response from before the measures were read reads 0 for them", async () => {
    const message: string | null =
      await ExceptionMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
        dataToProcess: {
          projectId: PROJECT_ID,
          exceptionCount: 40,
          exceptionQuery: {},
          monitorId: ObjectID.generate(),
        } as ExceptionMonitorResponse,
        criteriaFilter: filter(CheckOn.NewExceptionCount, 0),
      });

    expect(message).toBe(null);
  });

  test("another check is not an exception measure", () => {
    expect(
      ExceptionMonitorCriteria.getMeasuredValue(response(), CheckOn.LogCount),
    ).toBe(null);
  });

  test("the status timeline says what was seen, for each", () => {
    const describe: (checkOn: CheckOn) => string | null = (
      checkOn: CheckOn,
    ): string | null => {
      return MonitorCriteriaObservationBuilder.describeExceptionCountObservation(
        { dataToProcess: response(), checkOn },
      );
    };

    expect(describe(CheckOn.ExceptionCount)).toBe("Exception count was 40.");
    expect(describe(CheckOn.NewExceptionCount)).toBe(
      "2 exceptions were seen for the first time in the window.",
    );
    expect(describe(CheckOn.RegressedExceptionCount)).toBe(
      "1 resolved exception came back in the window.",
    );
    expect(describe(CheckOn.ExceptionCountIncreasePercent)).toBe(
      "Exception count was 40, 300% above the usual 10 per window over the day before.",
    );
  });
});

describe("ExceptionMonitorMeasureReader.read: the learned baseline", () => {
  type BaselineRead = Parameters<typeof ExceptionLearnedBaselineUtil.read>[0];

  const baselineOf: (windowDays: number) => ExceptionLearnedBaseline = (
    windowDays: number,
  ): ExceptionLearnedBaseline => {
    return {
      windowDays,
      windowSeconds: 300,
      weeksOfHistory: 2,
      sampleCount: 24,
      mean: 2,
      stddev: 1.5,
      median: 2,
      madSigma: 1.5,
      minObserved: 0,
      maxObserved: 6,
    };
  };

  let reads: Array<BaselineRead>;

  function anomalyStep(
    options: Array<MetricAnomalyDetectionOptions | undefined>,
    extraCheckOns: Array<CheckOn> = [],
  ): MonitorStep {
    const step: MonitorStep = stepWith(extraCheckOns);
    const instance: MonitorCriteriaInstance =
      step.data!.monitorCriteria!.data!.monitorCriteriaInstanceArray[0]!;

    instance.data!.filters = [
      ...instance.data!.filters,
      ...options.map(
        (
          anomalyDetection: MetricAnomalyDetectionOptions | undefined,
        ): CriteriaFilter => {
          return {
            checkOn: CheckOn.ExceptionCount,
            filterType: FilterType.AnomalouslyHigh,
            value: undefined,
            metricMonitorOptions: { anomalyDetection },
          };
        },
      ),
    ];

    return step;
  }

  const countQuery: Record<string, unknown> = {
    projectId: PROJECT_ID,
    time: new InBetween(new Date(UNTIL.getTime() - 300000), UNTIL),
  };
  const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of([
    "resolved-one",
  ]);

  async function readStep(
    monitorStep: MonitorStep,
    overrides: Partial<MonitorStepExceptionMonitor> = {},
  ): Promise<ExceptionMonitorMeasures> {
    return await ExceptionMonitorMeasureReader.read({
      projectId: PROJECT_ID,
      monitorStep,
      config: config(overrides),
      countQuery,
      excluded,
      exceptionCount: 40,
      evaluateUntil: UNTIL,
    });
  }

  beforeEach(() => {
    reads = [];

    jest.spyOn(ExceptionLearnedBaselineUtil, "read").mockImplementation((async (
      data: BaselineRead,
    ) => {
      reads.push(data);
      return baselineOf(data.windowDays);
    }) as never);
  });

  test("a plain count reads no baseline", async () => {
    expect(await read([CheckOn.ExceptionCount])).toEqual({});
    expect(reads).toHaveLength(0);
  });

  test("the rise over the usual still reads the day before, and no baseline", async () => {
    await read([CheckOn.ExceptionCountIncreasePercent]);

    expect(occurrenceCalls).toHaveLength(1);
    expect(reads).toHaveLength(0);
  });

  test("an anomaly condition reads its baseline, and not the day before", async () => {
    const measures: ExceptionMonitorMeasures = await readStep(
      anomalyStep([undefined]),
    );

    expect(measures).toEqual({ exceptionLearnedBaselines: [baselineOf(14)] });
    expect(occurrenceCalls).toHaveLength(0);
    expect(groupCalls).toHaveLength(0);
  });

  test("it is the window's own query that is read, ending when the check does", async () => {
    await readStep(anomalyStep([undefined]));

    expect(reads).toHaveLength(1);
    expect(reads[0]).toMatchObject({
      projectId: PROJECT_ID,
      telemetryServiceIds: [SERVICE_ID],
      windowStart: new Date(UNTIL.getTime() - 300000),
      windowEnd: UNTIL,
      windowSeconds: 300,
      windowDays: 14,
    });
    expect(reads[0]!.countQuery).toBe(countQuery);
    // The resolved and archived it leaves out go with it (#12264).
    expect(reads[0]!.excluded).toBe(excluded);
  });

  test("one read per baseline window, not per criteria", async () => {
    const measures: ExceptionMonitorMeasures = await readStep(
      anomalyStep([undefined, { windowDays: 28 }, { windowDays: 28 }]),
    );

    expect(
      reads.map((data: BaselineRead): number => {
        return data.windowDays;
      }),
    ).toEqual([14, 28]);
    expect(measures.exceptionLearnedBaselines).toEqual([
      baselineOf(14),
      baselineOf(28),
    ]);
  });

  test("a window that is not a whole number of seconds is rounded: countPerWindow takes whole ones", async () => {
    await readStep(anomalyStep([undefined]), {
      lastXSecondsOfExceptions: 90.4,
    });

    expect(reads[0]!.windowSeconds).toBe(90);
  });

  test("read with the other measures, each is kept", async () => {
    groupCounts = [3];

    const measures: ExceptionMonitorMeasures = await readStep(
      anomalyStep([undefined], [CheckOn.NewExceptionCount]),
    );

    expect(measures.newExceptionCount).toBe(3);
    expect(measures.exceptionLearnedBaselines).toEqual([baselineOf(14)]);
  });

  test("a baseline that cannot be read is logged and left out; the check stands", async () => {
    const errors: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    jest
      .spyOn(ExceptionLearnedBaselineUtil, "read")
      .mockRejectedValue(new Error("timed out"));

    groupCounts = [3];

    const measures: ExceptionMonitorMeasures = await readStep(
      anomalyStep([undefined], [CheckOn.NewExceptionCount]),
    );

    expect(measures).toEqual({ newExceptionCount: 3 });
    expect(errors).toHaveBeenCalled();
  });

  test("one baseline window failing leaves the other", async () => {
    jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);

    jest.spyOn(ExceptionLearnedBaselineUtil, "read").mockImplementation((async (
      data: BaselineRead,
    ) => {
      if (data.windowDays === 28) {
        throw new Error("timed out");
      }

      return baselineOf(data.windowDays);
    }) as never);

    const measures: ExceptionMonitorMeasures = await readStep(
      anomalyStep([undefined, { windowDays: 28 }]),
    );

    expect(measures.exceptionLearnedBaselines).toEqual([baselineOf(14)]);
  });

  test("what was read is what the criteria judges", async () => {
    const step: MonitorStep = anomalyStep([undefined]);
    const measures: ExceptionMonitorMeasures = await readStep(step);

    expect(
      await ExceptionMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
        dataToProcess: {
          projectId: PROJECT_ID,
          monitorId: ObjectID.generate(),
          exceptionCount: 40,
          exceptionQuery: {},
          ...measures,
        } as ExceptionMonitorResponse,
        criteriaFilter:
          step.data!.monitorCriteria!.data!.monitorCriteriaInstanceArray[0]!
            .data!.filters[0]!,
      }),
    ).toContain("expected for this hour of the week");
  });
});
