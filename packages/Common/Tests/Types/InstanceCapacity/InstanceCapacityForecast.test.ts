import { describe, expect, test } from "@jest/globals";
import OneUptimeDate from "../../../Types/Date";
import InstanceCapacityUtil, {
  InstanceCapacityCheck,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacityState,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  INSTANCE_CAPACITY_TREND_POINT_MS,
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
  getInstanceCapacityForecastDays,
  getInstanceCapacitySampleForecast,
  getInstanceCapacityTrend,
  getInstanceCapacityTrendPercent,
  parseInstanceCapacityForecast,
  parseInstanceCapacityTrend,
  toInstanceCapacityForecast,
} from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { createTranslator, Translator } from "../../../Types/Translator";

/*
 * WHERE EACH OF THIS SERVER'S LIMITS IS HEADING (#12799).
 *
 * A limit's trend is the last sample of each six hours of its last 30
 * days, and its forecast the median of its daily changes over the last two
 * weeks. ClickHouse's disk is near its limit once it is forecast to fill
 * within two weeks, however full it is, and critical within three days.
 */

const GB: number = 1000 * 1000 * 1000;
const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const ENGLISH: Translator = createTranslator(undefined, "en");

// A sample every six hours over `days` days, growing `perDay`, up to now.
const trendOf: (data: {
  days: number;
  now: number;
  perDay: number;
  limit: number | null;
}) => Array<InstanceCapacityTrendPoint> = (data: {
  days: number;
  now: number;
  perDay: number;
  limit: number | null;
}): Array<InstanceCapacityTrendPoint> => {
  const points: Array<InstanceCapacityTrendPoint> = [];

  for (let ago: number = data.days * DAY; ago >= 0; ago -= 6 * HOUR) {
    points.push({
      time: NOW.getTime() - ago,
      value: data.now - (ago / DAY) * data.perDay,
      limit: data.limit,
    });
  }

  return points;
};

const forecastIn: (days: number) => InstanceCapacityForecast = (
  days: number,
): InstanceCapacityForecast => {
  return toInstanceCapacityForecast({
    growth: { state: "days", days },
    perDay: (60 * GB) / days,
    basis: InstanceCapacityForecastBasis.Partitions,
    now: NOW,
  });
};

// One ClickHouse disk of 100 GB, at `percent` used, with a forecast.
const diskAt: (data: {
  percent: number;
  forecast?: InstanceCapacityForecast | undefined;
  host?: string | undefined;
}) => InstanceCapacityClickhouseDiskReading = (data: {
  percent: number;
  forecast?: InstanceCapacityForecast | undefined;
  host?: string | undefined;
}): InstanceCapacityClickhouseDiskReading => {
  return {
    host: data.host ?? "chi-0-0",
    diskName: "default",
    usedBytes: data.percent * GB,
    totalBytes: 100 * GB,
    ...(data.forecast ? { forecast: data.forecast } : {}),
  };
};

const evaluateDisks: (
  readings: Array<InstanceCapacityClickhouseDiskReading>,
  wasNearLimit?: boolean,
) => InstanceCapacityResult = (
  readings: Array<InstanceCapacityClickhouseDiskReading>,
  wasNearLimit: boolean = false,
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluateClickhouseDisk({
    readings,
    wasNearLimit,
  });
};

describe("a limit's forecast from its samples", () => {
  test("10 GB a day on a 100 GB disk at 40% runs out in about 6 days", () => {
    const forecast: InstanceCapacityForecast =
      getInstanceCapacitySampleForecast({
        trend: trendOf({
          days: 10,
          now: 40 * GB,
          perDay: 10 * GB,
          limit: 100 * GB,
        }),
        current: 40 * GB,
        limit: 100 * GB,
        now: NOW,
      });

    expect(forecast).toEqual({
      state: "days",
      days: 6,
      perDay: 10 * GB,
      basis: InstanceCapacityForecastBasis.Samples,
      fullAt: new Date(NOW.getTime() + 6 * DAY).toISOString(),
    });
  });

  test("a flat limit is not growing; a new server has not enough history", () => {
    expect(
      getInstanceCapacitySampleForecast({
        trend: trendOf({ days: 10, now: 40 * GB, perDay: 0, limit: 100 * GB }),
        current: 40 * GB,
        limit: 100 * GB,
        now: NOW,
      }),
    ).toMatchObject({ state: "not-growing", basis: "samples" });

    // Two days of samples: one change from day to day is not enough.
    expect(
      getInstanceCapacitySampleForecast({
        trend: trendOf({
          days: 1,
          now: 40 * GB,
          perDay: 10 * GB,
          limit: 100 * GB,
        }),
        current: 40 * GB,
        limit: 100 * GB,
        now: NOW,
      }),
    ).toEqual({ state: "not-enough-history", perDay: null, basis: null });
  });

  test("the days until a forecast's limit: 0 when there, none when it does not run out", () => {
    expect(getInstanceCapacityForecastDays(forecastIn(6))).toBe(6);
    expect(
      getInstanceCapacityForecastDays({
        state: "full",
        perDay: null,
        basis: null,
      }),
    ).toBe(0);
    expect(
      getInstanceCapacityForecastDays({
        state: "not-growing",
        perDay: 0,
        basis: InstanceCapacityForecastBasis.Samples,
      }),
    ).toBeNull();
    expect(getInstanceCapacityForecastDays(undefined)).toBeNull();
  });
});

describe("a limit's trend", () => {
  test("the last sample of each six hours of the last 30 days, oldest first", () => {
    // 06:00 to 12:00 is one stretch, and 00:00 to 06:00 the one before it.
    const stretch: number = Date.parse("2026-12-04T06:00:00.000Z");

    expect(stretch % INSTANCE_CAPACITY_TREND_POINT_MS).toBe(0);

    const trend: Array<InstanceCapacityTrendPoint> = getInstanceCapacityTrend({
      samples: [
        { time: stretch + HOUR, value: 2, limit: 10 },
        { time: stretch, value: 1, limit: 10 },
        { time: stretch - HOUR, value: 0.5, limit: 10 },
        // Older than 30 days, and ahead of now: left out.
        { time: NOW.getTime() - 31 * DAY, value: 9, limit: 10 },
        { time: NOW.getTime() + HOUR, value: 9, limit: 10 },
      ],
      now: NOW,
    });

    expect(trend).toEqual([
      { time: stretch - HOUR, value: 0.5, limit: 10 },
      { time: stretch + HOUR, value: 2, limit: 10 },
    ]);
    expect(getInstanceCapacityTrendPercent(trend[1]!)).toBe(20);
    expect(
      getInstanceCapacityTrendPercent({ time: 0, value: 5, limit: null }),
    ).toBeNull();
  });
});

describe("read back as the API wrote it", () => {
  test("a forecast is read strictly", () => {
    const forecast: InstanceCapacityForecast = {
      ...forecastIn(6),
      settlesAt: 160 * GB,
    };

    expect(
      parseInstanceCapacityForecast(JSON.parse(JSON.stringify(forecast))),
    ).toEqual(forecast);

    for (const value of [
      null,
      "days",
      { state: "soon" },
      { state: "days", days: -1 },
      { state: "days", days: "6" },
    ]) {
      expect(parseInstanceCapacityForecast(value)).toBeNull();
    }

    // What it cannot read of it is left out, never guessed.
    expect(
      parseInstanceCapacityForecast({
        state: "not-growing",
        perDay: "fast",
        basis: "tea leaves",
        fullAt: "2026-12-10T12:00:00.000Z",
        settlesAt: -5,
      }),
    ).toEqual({ state: "not-growing", perDay: null, basis: null });
  });

  test("a trend keeps the points it can read, oldest first", () => {
    expect(
      parseInstanceCapacityTrend([
        { time: 2, value: 20, limit: 100 },
        { time: 1, value: 10 },
        { time: "3", value: 30 },
        null,
      ]),
    ).toEqual([
      { time: 1, value: 10, limit: null },
      { time: 2, value: 20, limit: 100 },
    ]);
    expect(parseInstanceCapacityTrend({})).toBeNull();
  });

  test("a result keeps its forecast and trend through the API", () => {
    const result: InstanceCapacityResult = {
      ...evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(6) })]),
      trend: trendOf({
        days: 2,
        now: 40 * GB,
        perDay: 10 * GB,
        limit: 100 * GB,
      }),
    };

    expect(
      InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result))),
    ).toEqual(result);
  });
});

describe("ClickHouse's disk, by when it fills", () => {
  test("at 40% and forecast to fill in 6 days, it is near its limit", () => {
    const result: InstanceCapacityResult = evaluateDisks([
      diskAt({ percent: 40, forecast: forecastIn(6) }),
    ]);

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.forecast).toEqual(forecastIn(6));
    expect(result.clickhouseDisk?.forecast).toEqual(forecastIn(6));
    expect(InstanceCapacityUtil.isCritical(result)).toBe(false);
  });

  test("near within two weeks, healthy again from three weeks", () => {
    expect(
      evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(15) })]).state,
    ).toBe(InstanceCapacityState.Healthy);
    expect(
      evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(15) })], true)
        .state,
    ).toBe(InstanceCapacityState.NearLimit);
    expect(
      evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(22) })], true)
        .state,
    ).toBe(InstanceCapacityState.Healthy);
  });

  test("critical within three days, however full", () => {
    expect(
      InstanceCapacityUtil.isCritical(
        evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(2.5) })]),
      ),
    ).toBe(true);
    expect(
      InstanceCapacityUtil.isCritical(
        evaluateDisks([diskAt({ percent: 40, forecast: forecastIn(4) })]),
      ),
    ).toBe(false);
  });

  test("a disk not growing, or with too little history, is judged by how full it is", () => {
    for (const forecast of [
      { state: "not-growing", perDay: null, basis: null },
      { state: "not-enough-history", perDay: null, basis: null },
    ] as Array<InstanceCapacityForecast>) {
      expect(evaluateDisks([diskAt({ percent: 40, forecast })]).state).toBe(
        InstanceCapacityState.Healthy,
      );
      expect(evaluateDisks([diskAt({ percent: 85, forecast })]).state).toBe(
        InstanceCapacityState.NearLimit,
      );
    }
  });

  test("it names the disk nearest its limit: critical, then near, then the fullest", () => {
    // One filling in 5 days at 30% before one at 70% that is not.
    expect(
      evaluateDisks([
        diskAt({ host: "a", percent: 70 }),
        diskAt({ host: "b", percent: 30, forecast: forecastIn(5) }),
      ]).clickhouseDisk?.host,
    ).toBe("b");

    // One filling in 2 days before one at 85%.
    expect(
      evaluateDisks([
        diskAt({ host: "a", percent: 85 }),
        diskAt({ host: "b", percent: 30, forecast: forecastIn(2) }),
      ]).clickhouseDisk?.host,
    ).toBe("b");

    // Both critical: the fuller.
    expect(
      evaluateDisks([
        diskAt({ host: "a", percent: 95 }),
        diskAt({ host: "b", percent: 30, forecast: forecastIn(2) }),
      ]).clickhouseDisk?.host,
    ).toBe("a");

    // None near: the fullest, as before forecasts.
    const healthy: InstanceCapacityResult = evaluateDisks([
      diskAt({ host: "a", percent: 30, forecast: forecastIn(40) }),
      diskAt({ host: "b", percent: 60 }),
    ]);

    expect(healthy.clickhouseDisk?.host).toBe("b");
    expect(healthy.state).toBe(InstanceCapacityState.Healthy);
    expect(healthy.forecast).toBeUndefined();
  });
});

describe("when it runs out, in words", () => {
  const diskWords: (forecast: InstanceCapacityForecast) => string | null = (
    forecast: InstanceCapacityForecast,
  ): string | null => {
    return InstanceCapacityUtil.getWords(
      evaluateDisks([diskAt({ percent: 40, forecast })]),
      ENGLISH,
    ).forecast;
  };

  test("a disk: at its rate, in about so many days, and the day", () => {
    const forecast: InstanceCapacityForecast = forecastIn(6);

    // Sizes are written with a no-break space, as the doctor writes them.
    expect(diskWords(forecast)).toBe(
      `At 10\u00A0GB a day, it fills in about 6 days, around ${OneUptimeDate.getDateAsLocalDayMonthYearString(forecast.fullAt!)}.`,
    );
    expect(diskWords(forecastIn(0.5))).toContain("in about less than a day");
    expect(diskWords(forecastIn(1.5))).toContain("in about 1 day,");
  });

  test("a disk full, or too new to say", () => {
    expect(diskWords({ state: "full", perDay: null, basis: null })).toBe(
      "It is full.",
    );
    expect(
      diskWords({ state: "not-enough-history", perDay: null, basis: null }),
    ).toBe("There is not enough history yet to say when it reaches its limit.");
  });

  /*
   * What ClickHouse's partitions tell is how telemetry grows. PostgreSQL,
   * images and backups may be on the same disk, so the sentence says no more
   * than that (#13066). The disk's own samples see all that is on it.
   */
  test.each([
    {
      of: "telemetry that settles",
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: 60 * GB,
      words:
        "Telemetry stops growing at its retention. The disk then holds about 60\u00A0GB of 100\u00A0GB, if nothing else on it grows.",
    },
    {
      of: "telemetry that settles just under the disk's size",
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: 99 * GB,
      words:
        "Telemetry stops growing at its retention. The disk then holds about 99\u00A0GB of 100\u00A0GB, if nothing else on it grows.",
    },
    {
      of: "telemetry that settles at no figure to name",
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: 0,
      words: "Telemetry on this disk is not growing.",
    },
    {
      of: "telemetry that settles at the disk's size",
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: 100 * GB,
      words: "Telemetry on this disk is not growing.",
    },
    {
      of: "telemetry whose end is not known",
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: null,
      words: "Telemetry on this disk is not growing.",
    },
    {
      of: "a disk by its own samples",
      basis: InstanceCapacityForecastBasis.Samples,
      settlesAt: null,
      words: "It is not growing.",
    },
    {
      of: "a disk whose server did not say what it went by",
      basis: null,
      settlesAt: null,
      words: "It is not growing.",
    },
  ])(
    "not growing: $of",
    ({
      basis,
      settlesAt,
      words,
    }: {
      basis: InstanceCapacityForecastBasis | null;
      settlesAt: number | null;
      words: string;
    }) => {
      expect(
        diskWords({
          state: "not-growing",
          perDay: null,
          basis: basis,
          ...(settlesAt === null ? {} : { settlesAt: settlesAt }),
        }),
      ).toBe(words);
    },
  );

  test("another limit: at its growth of the last two weeks", () => {
    const forecast: InstanceCapacityForecast = toInstanceCapacityForecast({
      growth: { state: "days", days: 3 },
      perDay: 10,
      basis: InstanceCapacityForecastBasis.Samples,
      now: NOW,
    });
    const result: InstanceCapacityResult = {
      ...InstanceCapacityUtil.evaluatePostgres({
        reading: { inUse: 70, max: 100 },
        wasNearLimit: false,
      }),
      forecast,
    };

    expect(InstanceCapacityUtil.getWords(result, ENGLISH).forecast).toBe(
      `At its growth of the last two weeks, it reaches its limit in about 3 days, around ${OneUptimeDate.getDateAsLocalDayMonthYearString(forecast.fullAt!)}.`,
    );

    // No forecast read: nothing said.
    expect(
      InstanceCapacityUtil.getWords({ ...result, forecast: undefined }, ENGLISH)
        .forecast,
    ).toBeNull();
  });
});

describe("what a result describes, as its samples keep it", () => {
  test("its scope and its value against its limit", () => {
    const valkey: InstanceCapacityResult = InstanceCapacityUtil.evaluateValkey({
      readings: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: 300,
          maxBytes: 1000,
        },
      ],
      refusePercent: 85,
      wasNearLimit: false,
    });

    expect(InstanceCapacityUtil.getScope(valkey)).toBe(
      InstanceCapacityValkey.Valkey,
    );
    expect(InstanceCapacityUtil.getCurrentValue(valkey)).toEqual({
      value: 300,
      limit: 1000,
    });

    const disk: InstanceCapacityResult = evaluateDisks([
      diskAt({ percent: 40 }),
    ]);

    expect(InstanceCapacityUtil.getScope(disk)).toBe("chi-0-0 default");
    expect(InstanceCapacityUtil.getCurrentValue(disk)).toEqual({
      value: 40 * GB,
      limit: 100 * GB,
    });

    const probe: InstanceCapacityResult = InstanceCapacityUtil.evaluateProbes({
      readings: [{ probeId: "p1", probeName: "EU", monitors: 500, late: 3 }],
      hasGlobalProbes: true,
      wasNearLimit: false,
    });

    expect(InstanceCapacityUtil.getScope(probe)).toBe("p1");
    // Its line: 10% of its monitors, and at least 10.
    expect(InstanceCapacityUtil.getCurrentValue(probe)).toEqual({
      value: 3,
      limit: 50,
    });

    expect(
      InstanceCapacityUtil.getScope({
        check: InstanceCapacityCheck.ClickhouseDisk,
        state: InstanceCapacityState.Unknown,
        setting: InstanceCapacitySetting.ClickhouseDisk,
      }),
    ).toBeNull();
  });
});
