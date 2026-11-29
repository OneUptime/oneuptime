import PromQLEngine from "../../../Utils/PromQL/PromQLEngine";
import {
  PromQLQueryResult,
  PromQLResultType,
  PromQLSeries,
  PromQLSeriesSelection,
  PromQLSeriesSource,
} from "../../../Utils/PromQL/PromQLEngineTypes";
import {
  PromQLLabels,
  formatPromQLLabels,
  matchesPromQLMatchers,
} from "../../../Utils/PromQL/PromQLLabels";
import { describe, expect, test } from "@jest/globals";

/*
 * A STALE MARKER ENDS ITS SERIES, AS PROMETHEUS READS IT (#11647).
 *
 * Prometheus writes a staleness marker for each series a scrape stops
 * returning, and for every series of a target whose scrape failed. An
 * instant selector finds nothing in a series whose latest sample at or
 * before the evaluation time is a marker, however recent the sample before
 * it (promql/engine.go: value.IsStaleNaN), and a range drops the markers,
 * keeping the samples. Before this the engine knew no marker: the series'
 * last value stood for the whole five-minute lookback after it ended.
 *
 * Series held in memory carry their markers as PromQLSeries
 * .staleTimestampsMs, as PromQLMetricRows hands them over from ClickHouse.
 * Every expected value is worked out by hand from Prometheus' rules.
 */

interface TestSeries {
  labels: PromQLLabels;
  // [seconds, value]
  samples: Array<[number, number]>;
  // Seconds at which the series was marked stale.
  stale?: Array<number>;
}

class MemorySource implements PromQLSeriesSource {
  public constructor(private readonly data: Array<TestSeries>) {}

  public async select(
    selection: PromQLSeriesSelection,
  ): Promise<Array<PromQLSeries>> {
    const inWindow: (seconds: number) => boolean = (
      seconds: number,
    ): boolean => {
      return (
        seconds * 1000 > selection.startTimeMs &&
        seconds * 1000 <= selection.endTimeMs
      );
    };
    const result: Array<PromQLSeries> = [];

    for (const item of this.data) {
      if (!matchesPromQLMatchers(item.labels, selection.matchers)) {
        continue;
      }

      const samples: Array<[number, number]> = item.samples.filter(
        (sample: [number, number]): boolean => {
          return inWindow(sample[0]);
        },
      );

      if (samples.length === 0) {
        continue;
      }

      result.push({
        labels: item.labels,
        timestampsMs: samples.map((sample: [number, number]): number => {
          return sample[0] * 1000;
        }),
        values: samples.map((sample: [number, number]): number => {
          return sample[1];
        }),
        staleTimestampsMs: (item.stale || [])
          .filter(inWindow)
          .map((seconds: number): number => {
            return seconds * 1000;
          }),
      });
    }

    return result;
  }
}

// Every 60 s from 60 s: up 1 to 300 s, a failed scrape at 330 s, back at 480 s.
const POOL: TestSeries = {
  labels: { __name__: "xcp_pool_connected", pool: "a" },
  samples: [
    [60, 1],
    [120, 1],
    [180, 1],
    [240, 1],
    [300, 1],
    [480, 1],
    [540, 1],
  ],
  stale: [330],
};

// The same series, never marked stale.
const STEADY: TestSeries = {
  labels: { __name__: "xcp_pool_connected", pool: "b" },
  samples: [
    [60, 1],
    [120, 1],
    [180, 1],
    [240, 1],
    [300, 1],
  ],
};

// A counter that ended at 330 s and came back with its total grown.
const REQUESTS: TestSeries = {
  labels: { __name__: "requests_total", pod: "a" },
  samples: [
    [60, 100],
    [120, 200],
    [180, 300],
    [240, 400],
    [300, 500],
    [480, 800],
    [540, 900],
  ],
  stale: [330],
};

function engineOf(data: Array<TestSeries>): PromQLEngine {
  return new PromQLEngine(new MemorySource(data));
}

// An instant query's answer as { labels: value }.
async function instant(
  data: Array<TestSeries>,
  query: string,
  seconds: number,
): Promise<Record<string, number>> {
  const result: PromQLQueryResult = await engineOf(data).instantQuery(
    query,
    seconds * 1000,
  );
  const answer: Record<string, number> = {};

  if (result.resultType === PromQLResultType.Scalar) {
    answer["scalar"] = result.value;
    return answer;
  }

  if (result.resultType !== PromQLResultType.Vector) {
    throw new Error(`Not a vector: ${result.resultType}`);
  }

  for (const sample of result.samples) {
    answer[formatPromQLLabels(sample.labels)] = sample.value;
  }

  return answer;
}

describe("PromQL and stale markers", () => {
  describe("an instant selector", () => {
    test("reads a series' last sample before its marker", async () => {
      expect(await instant([POOL], "xcp_pool_connected", 320)).toEqual({
        'xcp_pool_connected{pool="a"}': 1,
      });
    });

    test("finds nothing from the marker on, though the sample before it is in the lookback", async () => {
      // 300 s is 30 s before 330 s, well inside five minutes.
      expect(await instant([POOL], "xcp_pool_connected", 330)).toEqual({});
      expect(await instant([POOL], "xcp_pool_connected", 360)).toEqual({});
      expect(await instant([POOL], "xcp_pool_connected", 470)).toEqual({});
    });

    test("reads the series again from its next sample", async () => {
      expect(await instant([POOL], "xcp_pool_connected", 480)).toEqual({
        'xcp_pool_connected{pool="a"}': 1,
      });
    });

    test("leaves the series that were not marked as they were", async () => {
      expect(
        await instant([POOL, STEADY], "xcp_pool_connected", 360),
      ).toEqual({ 'xcp_pool_connected{pool="b"}': 1 });
    });

    test("count() leaves the ended series out, and absent() says it is gone", async () => {
      expect(await instant([POOL], "count(xcp_pool_connected)", 360)).toEqual(
        {},
      );
      expect(await instant([POOL], "absent(xcp_pool_connected)", 360)).toEqual(
        { "{}": 1 },
      );
      expect(await instant([POOL], "absent(xcp_pool_connected)", 320)).toEqual(
        {},
      );
    });

    test("timestamp() names no time for the ended series", async () => {
      expect(
        await instant([POOL], "timestamp(xcp_pool_connected)", 360),
      ).toEqual({});
    });

    test("an offset reads the series as it stood then", async () => {
      expect(
        await instant([POOL], "xcp_pool_connected offset 2m", 440),
      ).toEqual({ 'xcp_pool_connected{pool="a"}': 1 });
      expect(
        await instant([POOL], "xcp_pool_connected offset 2m", 450),
      ).toEqual({});
    });

    test("a comparison finds nothing of the ended series to keep: its last 1 no longer stands", async () => {
      expect(await instant([POOL], "xcp_pool_connected > 0", 320)).toEqual({
        'xcp_pool_connected{pool="a"}': 1,
      });
      expect(await instant([POOL], "xcp_pool_connected > 0", 360)).toEqual(
        {},
      );
    });
  });

  describe("a range", () => {
    test("keeps the samples and drops the marker: last_over_time reads the last sample", async () => {
      expect(
        await instant([POOL], "last_over_time(xcp_pool_connected[5m])", 360),
      ).toEqual({ 'xcp_pool_connected{pool="a"}': 1 });
    });

    test("count_over_time counts the samples, never the marker", async () => {
      // The range (60 s, 360 s] holds the samples at 120 to 300 s.
      expect(
        await instant([POOL], "count_over_time(xcp_pool_connected[5m])", 360),
      ).toEqual({ '{pool="a"}': 4 });
    });

    test("rate() over a range across the marker reads the counter as it ran: no reset, no spike", async () => {
      const across: Record<string, number> = await instant(
        [REQUESTS],
        "rate(requests_total[10m])",
        540,
      );

      /*
       * 800 between the samples at 60 s and 540 s, over a ten-minute range
       * that starts 120 s before the first: Prometheus 3 extrapolates half
       * an average step (40 s) back from it, so 800 * 520 / 480 / 600. A
       * marker read as a reset to 0 at 330 s would have added the 500
       * before it: 1300 * 520 / 480 / 600, about 2.35.
       */
      expect(across['{pod="a"}']).toBeCloseTo((800 * 520) / 480 / 600, 10);
    });

    test("a subquery's steps from the marker to the next sample find nothing in the series", async () => {
      // Steps at 360 s and 420 s: both after the marker, before 480 s.
      expect(
        await instant(
          [POOL],
          "count_over_time(xcp_pool_connected[2m:1m])",
          470,
        ),
      ).toEqual({});
      // Steps at 240 s and 300 s read it; the one at 360 s does not.
      expect(
        await instant(
          [POOL],
          "count_over_time(xcp_pool_connected[3m:1m])",
          360,
        ),
      ).toEqual({ '{pool="a"}': 2 });
    });
  });

  test("a range query shows a gap from the marker to the next sample, not the value standing", async () => {
    const result: PromQLQueryResult = await engineOf([POOL]).rangeQuery(
      "xcp_pool_connected",
      240 * 1000,
      540 * 1000,
      30 * 1000,
    );

    expect(result.resultType).toBe(PromQLResultType.Matrix);

    if (result.resultType !== PromQLResultType.Matrix) {
      return;
    }

    expect(result.series).toHaveLength(1);
    expect(
      result.series[0]!.points.map(
        (point: { timestampMs: number }): number => {
          return point.timestampMs / 1000;
        },
      ),
    ).toEqual([240, 270, 300, 480, 510, 540]);
  });

  test("a series never marked stale stands for the lookback, as before", async () => {
    expect(await instant([STEADY], "xcp_pool_connected", 590)).toEqual({
      'xcp_pool_connected{pool="b"}': 1,
    });
    expect(await instant([STEADY], "xcp_pool_connected", 600)).toEqual({});
  });
});
