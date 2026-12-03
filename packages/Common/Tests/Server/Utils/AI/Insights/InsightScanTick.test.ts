import { describe, expect, test } from "@jest/globals";
import {
  getInsightScanTickTime,
  isDailyInsightScanTick,
} from "../../../../../Server/Utils/AI/SRE/Insights/ScanTick";
import { InsightScanContext } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import { INSIGHT_SCAN_EVERY_MINUTES } from "../../../../../Types/AI/TelemetryAi";
import ObjectID from "../../../../../Types/ObjectID";

/*
 * A once-a-day detector (MetricDrift, DataDrift) looks on the scanner's
 * first tick of its hour (UTC), judged by when that tick's sweep over every
 * project began: whatever minute Workers stagger the scanner's cron to, and
 * however long the sweep takes to reach a project, a project gets one look
 * a day - never none, never two.
 */

const projectId: ObjectID = ObjectID.generate();

function at(iso: string): Date {
  return new Date(iso);
}

function context(data: {
  now: string;
  tickStartedAt?: string;
}): InsightScanContext {
  return {
    projectId,
    now: at(data.now),
    ...(data.tickStartedAt ? { tickStartedAt: at(data.tickStartedAt) } : {}),
  };
}

// The scanner's ticks of one UTC day, staggered to a minute and second.
function ticksOfDay(minuteOffset: number, secondOffset: number): Array<Date> {
  const ticks: Array<Date> = [];

  for (
    let minuteOfDay: number = minuteOffset;
    minuteOfDay < 24 * 60;
    minuteOfDay += INSIGHT_SCAN_EVERY_MINUTES
  ) {
    ticks.push(
      new Date(
        Date.UTC(
          2026,
          11,
          3,
          Math.floor(minuteOfDay / 60),
          minuteOfDay % 60,
          secondOffset,
        ),
      ),
    );
  }

  return ticks;
}

describe("isDailyInsightScanTick", () => {
  test("the hour's first fifteen minutes look; their end, the hour before and other hours do not", () => {
    const looks: (iso: string) => boolean = (iso: string): boolean => {
      return isDailyInsightScanTick(
        context({ now: iso, tickStartedAt: iso }),
        5,
      );
    };

    expect(looks("2026-12-03T05:00:00.000Z")).toBe(true);
    expect(looks("2026-12-03T05:05:59.000Z")).toBe(true);
    expect(looks("2026-12-03T05:14:59.999Z")).toBe(true);
    expect(looks("2026-12-03T05:15:00.000Z")).toBe(false);
    expect(looks("2026-12-03T05:59:59.999Z")).toBe(false);
    expect(looks("2026-12-03T04:59:59.999Z")).toBe(false);
    expect(looks("2026-12-03T06:00:00.000Z")).toBe(false);
    expect(looks("2026-12-03T17:05:00.000Z")).toBe(false);
  });

  test("the hour is UTC, whatever the server's time zone", () => {
    // 05:05 UTC is 00:05 in New York and 10:35 in Mumbai: the same instant.
    expect(
      isDailyInsightScanTick(
        context({ now: "2026-12-03T00:05:00.000-05:00" }),
        5,
      ),
    ).toBe(true);
    expect(
      isDailyInsightScanTick(
        context({ now: "2026-12-03T10:35:00.000+05:30" }),
        5,
      ),
    ).toBe(true);
  });

  test("the sweep's start decides, not the project's own clock", () => {
    // Reached late in the sweep that began on the hour's first tick: looks.
    expect(
      isDailyInsightScanTick(
        context({
          now: "2026-12-03T05:31:00.000Z",
          tickStartedAt: "2026-12-03T05:05:59.000Z",
        }),
        5,
      ),
    ).toBe(true);

    // In the window by its own clock, but its sweep began the tick before.
    expect(
      isDailyInsightScanTick(
        context({
          now: "2026-12-03T05:03:00.000Z",
          tickStartedAt: "2026-12-03T04:50:59.000Z",
        }),
        5,
      ),
    ).toBe(false);
  });

  test("without the sweep's start, the project's own clock decides", () => {
    const direct: InsightScanContext = context({
      now: "2026-12-03T05:05:59.000Z",
    });

    expect(getInsightScanTickTime(direct)).toBe(direct.now);
    expect(isDailyInsightScanTick(direct, 5)).toBe(true);
    expect(
      isDailyInsightScanTick(context({ now: "2026-12-03T05:20:59.000Z" }), 5),
    ).toBe(false);
  });

  test("whatever minute and second Workers stagger the scanner's cron to, every hour of the day gets exactly one look", () => {
    for (
      let minuteOffset: number = 0;
      minuteOffset < INSIGHT_SCAN_EVERY_MINUTES;
      minuteOffset++
    ) {
      for (const secondOffset of [0, 1, 30, 59]) {
        const ticks: Array<Date> = ticksOfDay(minuteOffset, secondOffset);
        expect(ticks).toHaveLength(96);

        for (let hour: number = 0; hour < 24; hour++) {
          const looks: Array<Date> = ticks.filter((tick: Date): boolean => {
            return isDailyInsightScanTick(
              { projectId, now: tick, tickStartedAt: tick },
              hour,
            );
          });

          expect(looks).toHaveLength(1);
          expect(looks[0]!.getUTCHours()).toBe(hour);
          expect(looks[0]!.getUTCMinutes()).toBe(minuteOffset);
        }
      }
    }
  });

  test("a sweep that outlasts its tick gives every project it reaches the look, and the next sweep gives none", () => {
    const sweepStart: string = "2026-12-03T05:05:59.000Z";

    for (const reachedAt of [
      "2026-12-03T05:05:59.000Z",
      "2026-12-03T05:14:00.000Z",
      "2026-12-03T05:16:00.000Z",
      "2026-12-03T05:40:00.000Z",
    ]) {
      expect(
        isDailyInsightScanTick(
          context({ now: reachedAt, tickStartedAt: sweepStart }),
          5,
        ),
      ).toBe(true);
    }

    for (const reachedAt of [
      "2026-12-03T05:20:59.000Z",
      "2026-12-03T05:29:00.000Z",
    ]) {
      expect(
        isDailyInsightScanTick(
          context({
            now: reachedAt,
            tickStartedAt: "2026-12-03T05:20:59.000Z",
          }),
          5,
        ),
      ).toBe(false);
    }
  });
});
