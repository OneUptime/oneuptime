import { describe, expect, test } from "@jest/globals";
import {
  DAY_IN_MS,
  GROWTH_FORECAST_MAXIMUM_DAYS,
  GrowthForecast,
  GrowthSample,
  getGrowthForecastAtRate,
  getGrowthForecastDate,
  getLeastSquaresSlope,
  getLinearGrowthForecast,
  getMedianDailyChange,
} from "../../../Types/Capacity/GrowthForecast";
import { getOpenStackForecast } from "../../../Types/OpenStack/OpenStackForecast";

/*
 * THE ONE FORECAST OF WHATEVER FILLS (#12799): OneUptime's own limits on
 * OneUptime Health > Capacity, and a customer's OpenStack, Proxmox and
 * Ceph storage, read the same states from the same rate.
 */

const GB: number = 1000 * 1000 * 1000;
const NOW: number = Date.UTC(2026, 11, 4, 12, 0, 0);

// One sample a day at noon, `days` of them up to today, growing `perDay`.
const daily: (data: {
  days: number;
  start: number;
  perDay: number;
}) => Array<GrowthSample> = (data: {
  days: number;
  start: number;
  perDay: number;
}): Array<GrowthSample> => {
  return Array.from({ length: data.days }, (_value: unknown, index: number) => {
    const age: number = data.days - 1 - index;

    return {
      time: NOW - age * DAY_IN_MS,
      value: data.start + index * data.perDay,
    };
  });
};

describe("getGrowthForecastAtRate", () => {
  test("10 GB a day on a 100 GB disk at 40% fills in 6 days", () => {
    expect(
      getGrowthForecastAtRate({
        current: 40 * GB,
        capacity: 100 * GB,
        perDay: 10 * GB,
      }),
    ).toEqual({ state: "days", days: 6 });
  });

  test("full at capacity, whatever its rate", () => {
    expect(
      getGrowthForecastAtRate({
        current: 100 * GB,
        capacity: 100 * GB,
        perDay: null,
      }),
    ).toEqual({ state: "full" });
  });

  test("flat or shrinking is not growing; past a year out too", () => {
    for (const perDay of [0, -GB]) {
      expect(
        getGrowthForecastAtRate({
          current: 40 * GB,
          capacity: 100 * GB,
          perDay,
        }),
      ).toEqual({ state: "not-growing" });
    }

    expect(
      getGrowthForecastAtRate({
        current: 0,
        capacity: (GROWTH_FORECAST_MAXIMUM_DAYS + 1) * GB,
        perDay: GB,
      }),
    ).toEqual({ state: "not-growing" });
  });

  test("an unknown rate or capacity is not enough history, never a number", () => {
    expect(
      getGrowthForecastAtRate({
        current: 40 * GB,
        capacity: 100 * GB,
        perDay: null,
      }),
    ).toEqual({ state: "not-enough-history" });

    for (const capacity of [null, undefined, 0, Number.NaN]) {
      expect(
        getGrowthForecastAtRate({ current: 40 * GB, capacity, perDay: GB }),
      ).toEqual({ state: "not-enough-history" });
    }
  });
});

describe("getLinearGrowthForecast", () => {
  test("a straight line through the samples, against capacity", () => {
    const forecast: GrowthForecast = getLinearGrowthForecast({
      samples: daily({ days: 5, start: 0, perDay: 10 * GB }),
      capacity: 100 * GB,
    });

    // 40 GB now, 10 GB a day: 6 days left.
    expect(forecast.state).toBe("days");
    expect(forecast.state === "days" ? forecast.days : null).toBeCloseTo(6, 6);
  });

  test("too few samples, or too short a span, is not enough history", () => {
    expect(
      getLinearGrowthForecast({
        samples: daily({ days: 2, start: 0, perDay: GB }),
        capacity: 100 * GB,
      }),
    ).toEqual({ state: "not-enough-history" });

    expect(
      getLinearGrowthForecast({
        samples: [
          { time: NOW - 60 * 1000, value: 1 },
          { time: NOW - 30 * 1000, value: 2 },
          { time: NOW, value: 3 },
        ],
        capacity: 100,
        minimumHours: 6,
      }),
    ).toEqual({ state: "not-enough-history" });
  });

  test("full is said before anything else, even from one sample", () => {
    expect(
      getLinearGrowthForecast({
        samples: [{ time: NOW, value: 120 }],
        capacity: 100,
      }),
    ).toEqual({ state: "full" });
  });

  test("OpenStack's forecast is this one, with its six hours", () => {
    const samples: Array<{ time: number; used: number }> = daily({
      days: 5,
      start: 0,
      perDay: 10 * GB,
    }).map((sample: GrowthSample) => {
      return { time: sample.time, used: sample.value };
    });

    expect(getOpenStackForecast({ samples, capacity: 100 * GB })).toEqual(
      getLinearGrowthForecast({
        samples: daily({ days: 5, start: 0, perDay: 10 * GB }),
        capacity: 100 * GB,
        minimumHours: 6,
      }),
    );
  });

  test("the slope is per millisecond, and flat for one time", () => {
    expect(
      getLeastSquaresSlope([
        { time: 0, value: 0 },
        { time: DAY_IN_MS, value: 10 },
      ])! * DAY_IN_MS,
    ).toBeCloseTo(10, 6);
    expect(
      getLeastSquaresSlope([
        { time: 5, value: 1 },
        { time: 5, value: 3 },
      ]),
    ).toBe(0);
    expect(getLeastSquaresSlope([{ time: 5, value: 1 }])).toBeNull();
  });
});

describe("getMedianDailyChange", () => {
  test("each day read as its last sample, the median of the changes", () => {
    const samples: Array<GrowthSample> = [
      ...daily({ days: 6, start: 0, perDay: 10 * GB }),
      // A burst earlier on the last day: the day reads as its last sample.
      { time: NOW - 3 * 60 * 60 * 1000, value: 500 * GB },
    ];

    expect(getMedianDailyChange({ samples, now: NOW, minimumChanges: 3 })).toBe(
      10 * GB,
    );
  });

  test("one cleanup or one burst does not swing it", () => {
    const samples: Array<GrowthSample> = daily({
      days: 8,
      start: 0,
      perDay: 10 * GB,
    });

    samples[3] = { ...samples[3]!, value: samples[3]!.value - 300 * GB };

    expect(getMedianDailyChange({ samples, now: NOW })).toBe(10 * GB);
  });

  test("too few days after one another is no rate", () => {
    expect(
      getMedianDailyChange({
        samples: daily({ days: 3, start: 0, perDay: GB }),
        now: NOW,
        minimumChanges: 3,
      }),
    ).toBeNull();

    // Days with a gap between them are not a change from one day to the next.
    expect(
      getMedianDailyChange({
        samples: [
          { time: NOW - 6 * DAY_IN_MS, value: 0 },
          { time: NOW - 4 * DAY_IN_MS, value: 1 },
          { time: NOW - 2 * DAY_IN_MS, value: 2 },
          { time: NOW, value: 3 },
        ],
        now: NOW,
      }),
    ).toBeNull();
  });

  test("only the last `days` count", () => {
    const old: Array<GrowthSample> = daily({
      days: 30,
      start: 0,
      perDay: 50 * GB,
    }).slice(0, 15);
    const recent: Array<GrowthSample> = daily({
      days: 10,
      start: 1000 * GB,
      perDay: GB,
    });

    expect(
      getMedianDailyChange({
        samples: [...old, ...recent],
        now: NOW,
        days: 14,
      }),
    ).toBe(GB);
  });
});

describe("getGrowthForecastDate", () => {
  test("the day it fills: now when full, none when it does not", () => {
    const now: Date = new Date(NOW);

    expect(getGrowthForecastDate({ state: "days", days: 6 }, now)).toEqual(
      new Date(NOW + 6 * DAY_IN_MS),
    );
    expect(getGrowthForecastDate({ state: "full" }, now)).toEqual(now);
    expect(getGrowthForecastDate({ state: "not-growing" }, now)).toBeNull();
  });
});
