import { ClickhouseExecuteOptions } from "../../../../../Server/Services/AnalyticsDatabaseService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import { ERASURE_CHECK_EXECUTE_OPTIONS } from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasure";
import SecurityUserErasureEvents, {
  MAX_EVENT_HOURS_PER_READ,
  SecurityEventsByHour,
  SecurityEventsHour,
  SecurityEventsStretch,
  canPlanStretchFrom,
  planEventsStretch,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureEvents";
import ObjectID from "../../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE STRETCHES A CHECK READS THE EVENTS IN (#12590). Whether anything still
 * names the person is checked through every event of the project, and a
 * project can hold more than one read gets through in its time limit. So a
 * check reads them a stretch at a time, by when they happened: it reads how
 * many happened in each hour, then takes hours until the next would put the
 * stretch past the events one read takes. Each stretch starts where the
 * last one ended, the first has no start and the last no end, so no event
 * is left out, whenever it happened or was written.
 */

const HOUR: number = 60 * 60 * 1000;
const START: number = Date.parse("2026-11-02T00:00:00.000Z");
const MILLION: number = 1000 * 1000;

function hour(index: number, events: number): SecurityEventsHour {
  return { startMs: START + index * HOUR, events };
}

function at(index: number): number {
  return START + index * HOUR;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("planEventsStretch", () => {
  test("takes hours until the next would put the stretch past the events a read takes, each stretch from where the last ended", () => {
    const byHour: SecurityEventsByHour = {
      hours: [
        hour(0, 4 * MILLION),
        hour(1, 4 * MILLION),
        hour(2, 4 * MILLION),
        hour(3, MILLION),
        hour(5, 9 * MILLION),
        // More than a read takes, alone: a stretch of its own.
        hour(9, 30 * MILLION),
        hour(10, MILLION),
      ],
      isComplete: true,
    };
    const stretches: Array<SecurityEventsStretch> = [];
    let fromMs: number | null = null;

    for (;;) {
      const stretch: SecurityEventsStretch = planEventsStretch({
        fromMs,
        byHour,
        maxEvents: 10 * MILLION,
      });

      stretches.push(stretch);

      if (stretch.toMs === null) {
        break;
      }

      fromMs = stretch.toMs;
    }

    expect(stretches).toEqual([
      { fromMs: null, toMs: at(2) },
      { fromMs: at(2), toMs: at(5) },
      { fromMs: at(5), toMs: at(9) },
      { fromMs: at(9), toMs: at(10) },
      { fromMs: at(10), toMs: null },
    ]);
  });

  test("hours before where the check got to are passed over, in whatever order they were read", () => {
    expect(
      planEventsStretch({
        fromMs: at(2),
        byHour: {
          hours: [hour(3, 2), hour(0, 5), hour(2, 2), hour(1, 5), hour(4, 2)],
          isComplete: true,
        },
        maxEvents: 4,
      }),
    ).toEqual({ fromMs: at(2), toMs: at(4) });
  });

  test("no event from where the check got to: one stretch with no end, which reads whatever is written meanwhile", () => {
    expect(
      planEventsStretch({
        fromMs: at(7),
        byHour: { hours: [hour(1, 5)], isComplete: true },
        maxEvents: 10,
      }),
    ).toEqual({ fromMs: at(7), toMs: null });
    expect(
      planEventsStretch({
        fromMs: null,
        byHour: { hours: [], isComplete: true },
        maxEvents: 10,
      }),
    ).toEqual({ fromMs: null, toMs: null });
  });

  test("a read cut at its limit: the stretch ends with its last hour, and the read is made again from there", () => {
    const byHour: SecurityEventsByHour = {
      hours: [hour(0, 1), hour(1, 1), hour(2, 1)],
      isComplete: false,
    };

    expect(planEventsStretch({ fromMs: null, byHour, maxEvents: 10 })).toEqual({
      fromMs: null,
      toMs: at(3),
    });
    expect(canPlanStretchFrom(byHour, null)).toBe(true);
    expect(canPlanStretchFrom(byHour, at(2))).toBe(true);
    expect(canPlanStretchFrom(byHour, at(3))).toBe(false);
    expect(canPlanStretchFrom({ ...byHour, isComplete: true }, at(3))).toBe(
      true,
    );
  });
});

describe("how many events happened in each hour", () => {
  const PROJECT_ID: ObjectID = new ObjectID(
    "12590000-0000-4000-8000-0000000000a1",
  );

  function answer(rows: Array<Record<string, unknown>>): {
    statements: Array<Statement>;
    options: Array<ClickhouseExecuteOptions | undefined>;
  } {
    const statements: Array<Statement> = [];
    const options: Array<ClickhouseExecuteOptions | undefined> = [];

    jest
      .spyOn(SecurityEventService, "executeQuery")
      .mockImplementation(
        async (
          statement: unknown,
          executeOptions?: unknown,
        ): Promise<never> => {
          statements.push(statement as Statement);
          options.push(executeOptions as ClickhouseExecuteOptions | undefined);

          return {
            json: async () => {
              return { data: rows };
            },
          } as never;
        },
      );

    return { statements, options };
  }

  test("reads each hour as ClickHouse answers it - its 64-bit numbers as text - from the start of the hour", async () => {
    const first: number = Math.floor(START / HOUR);
    const { options } = answer([
      { eventsHour: String(first), hourEvents: "12" },
      { eventsHour: String(first + 5), hourEvents: "3000000" },
    ]);

    expect(
      await SecurityUserErasureEvents.countEventsByHour({
        projectId: PROJECT_ID,
        fromMs: null,
        executeOptions: ERASURE_CHECK_EXECUTE_OPTIONS,
      }),
    ).toEqual({
      hours: [
        { startMs: START, events: 12 },
        { startMs: START + 5 * HOUR, events: 3000000 },
      ],
      isComplete: true,
    });
    expect(options).toEqual([ERASURE_CHECK_EXECUTE_OPTIONS]);
  });

  test("an answer as long as the read's limit may have stopped there: read as not every hour", async () => {
    const first: number = Math.floor(START / HOUR);

    answer([
      { eventsHour: String(first), hourEvents: "1" },
      { eventsHour: String(first + 1), hourEvents: "1" },
    ]);

    expect(
      (
        await SecurityUserErasureEvents.countEventsByHour({
          projectId: PROJECT_ID,
          fromMs: at(0),
          limit: 2,
        })
      ).isComplete,
    ).toBe(false);
    expect(MAX_EVENT_HOURS_PER_READ).toBeGreaterThanOrEqual(24 * 365);
  });
});
