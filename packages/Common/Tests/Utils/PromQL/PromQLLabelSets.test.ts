import PromQLEngine from "../../../Utils/PromQL/PromQLEngine";
import {
  PromQLEvalValue,
  PromQLMatrixResultSeries,
  PromQLQueryResult,
  PromQLResultType,
  PromQLSeries,
  PromQLSeriesSelection,
  PromQLSeriesSource,
  PromQLVectorResultSample,
} from "../../../Utils/PromQL/PromQLEngineTypes";
import PromQLError from "../../../Utils/PromQL/PromQLError";
import { evaluatePromQLFunction } from "../../../Utils/PromQL/PromQLFunctionEvaluators";
import * as PromQLLabelsModule from "../../../Utils/PromQL/PromQLLabels";
import {
  PromQLLabels,
  dropMetricName,
  matchesPromQLMatchers,
  promQLLabelsKey,
} from "../../../Utils/PromQL/PromQLLabels";
import PromQLLabelSets from "../../../Utils/PromQL/PromQLLabelSets";
import {
  PromQLCall,
  PromQLExpression,
  PromQLValueType,
} from "../../../Utils/PromQL/PromQLAst";
import { parsePromQL } from "../../../Utils/PromQL/PromQLParser";
import { describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A RANGE QUERY WORKS OUT EACH SERIES' LABELS ONCE, NOT AT EVERY STEP (#12708).
 *
 * A range query evaluates its expression at every step, and every step
 * worked out again what the step before had worked out from the same
 * label sets:
 *
 *  - rate()'s copy of each series' labels without the metric name;
 *  - the duplicate check's key of each sample;
 *  - an aggregation's group and its key;
 *  - a match's signature and labels;
 *  - histogram_quantile()'s buckets;
 *  - label_replace()'s and label_join()'s labels;
 *  - the answer's key of each series.
 *
 * Each is now worked out once a label set for the evaluation
 * (PromQLLabelSets). What a query answers must not change: at every step a
 * range query answers what an instant query at that time answers, which
 * works out everything afresh, and an error is the same error.
 */

interface TestSeries {
  labels: PromQLLabels;
  // [seconds, value]
  samples: Array<[number, number]>;
}

// Series held in memory, each with one labels object, as a source keeps them.
class MemorySource implements PromQLSeriesSource {
  public constructor(private readonly data: Array<TestSeries>) {}

  public async select(
    selection: PromQLSeriesSelection,
  ): Promise<Array<PromQLSeries>> {
    const result: Array<PromQLSeries> = [];

    for (const item of this.data) {
      if (!matchesPromQLMatchers(item.labels, selection.matchers)) {
        continue;
      }

      const inWindow: Array<[number, number]> = item.samples.filter(
        (sample: [number, number]): boolean => {
          const timeMs: number = sample[0] * 1000;
          return (
            timeMs > selection.startTimeMs && timeMs <= selection.endTimeMs
          );
        },
      );

      if (inWindow.length > 0) {
        result.push({
          labels: item.labels,
          timestampsMs: inWindow.map((sample: [number, number]): number => {
            return sample[0] * 1000;
          }),
          values: inWindow.map((sample: [number, number]): number => {
            return sample[1];
          }),
        });
      }
    }

    return result;
  }
}

// A sample every 30 seconds for 20 minutes, from `value` of its index.
const every30s: (
  value: (index: number) => number,
) => Array<[number, number]> = (
  value: (index: number) => number,
): Array<[number, number]> => {
  const samples: Array<[number, number]> = [];

  for (let index: number = 0; index <= 40; index++) {
    samples.push([index * 30, value(index)]);
  }

  return samples;
};

const DATA: Array<TestSeries> = [
  ...["a", "b", "c", "d"].flatMap((instance: string, i: number) => {
    return ["api", "web"].map((job: string, j: number): TestSeries => {
      return {
        labels: {
          __name__: "requests_total",
          job,
          instance,
          zone: i % 2 === 0 ? "eu" : "us",
        },
        // Counters that reset once, midway.
        samples: every30s((index: number): number => {
          return ((index % 25) + 1) * (i + 1) * (j + 2);
        }),
      };
    });
  }),
  ...["a", "b", "c", "d"].map((instance: string, i: number): TestSeries => {
    return {
      labels: { __name__: "memory_bytes", instance, job: "api" },
      samples: every30s((index: number): number => {
        return 100 + ((index * (i + 3)) % 17) * 10;
      }),
    };
  }),
  ...["a", "b", "c", "d"].map((instance: string, i: number): TestSeries => {
    return {
      labels: {
        __name__: "instance_info",
        instance,
        team: i < 2 ? "core" : "edge",
      },
      samples: every30s((): number => {
        return 1;
      }),
    };
  }),
  ...["0.1", "0.5", "1", "+Inf"].flatMap((le: string, b: number) => {
    return ["api", "web"].map((job: string, j: number): TestSeries => {
      return {
        labels: { __name__: "latency_bucket", job, le },
        samples: every30s((index: number): number => {
          return (index + 1) * (b + 1) * (j + 1) * 3;
        }),
      };
    });
  }),
];

// A range query's answer, as series by their labels' key: [seconds, value] each.
const byKey: (
  result: PromQLQueryResult,
) => Map<string, { labels: PromQLLabels; points: Map<number, number> }> = (
  result: PromQLQueryResult,
): Map<string, { labels: PromQLLabels; points: Map<number, number> }> => {
  const series: Map<
    string,
    { labels: PromQLLabels; points: Map<number, number> }
  > = new Map();

  if (result.resultType !== PromQLResultType.Matrix) {
    throw new Error(`A range query answered ${result.resultType}.`);
  }

  for (const item of result.series as Array<PromQLMatrixResultSeries>) {
    const points: Map<number, number> = new Map();

    for (const point of item.points) {
      points.set(point.timestampMs, point.value);
    }

    series.set(promQLLabelsKey(item.labels), { labels: item.labels, points });
  }

  return series;
};

const START_MS: number = 5 * 60 * 1000;
const END_MS: number = 20 * 60 * 1000;
const STEP_MS: number = 60 * 1000;

const EXPRESSIONS: Array<string> = [
  "rate(requests_total[2m])",
  "sum by (job) (rate(requests_total[2m]))",
  "sum without (instance) (requests_total)",
  "avg by (zone) (memory_bytes)",
  "histogram_quantile(0.9, sum by (le, job) (rate(latency_bucket[2m])))",
  "histogram_quantile(0.5, rate(latency_bucket[2m]))",
  "requests_total / on (instance) group_left (team) instance_info",
  "memory_bytes * on (instance) instance_info",
  "rate(requests_total[2m]) / ignoring (job) group_left sum without (job) (rate(requests_total[2m]))",
  'label_replace(requests_total, "short", "$1", "instance", "(.).*")',
  'label_replace(memory_bytes, "short", "$1", "instance", "(z).*")',
  'label_join(requests_total, "id", "-", "job", "instance", "__name__")',
  "requests_total and requests_total > 20",
  "memory_bytes or instance_info",
  "requests_total unless on (instance) memory_bytes > 200",
  "-requests_total",
  "requests_total * 2",
  "2 > bool memory_bytes",
  "abs(-memory_bytes)",
  "round(memory_bytes / 3)",
  "clamp(memory_bytes, 120, 200)",
  "topk(2, requests_total)",
  "bottomk(1, memory_bytes)",
  'count_values("value", round(memory_bytes / 50))',
  "max_over_time(rate(requests_total[2m])[5m:1m])",
  "timestamp(memory_bytes)",
  "predict_linear(memory_bytes[5m], 60)",
  "quantile_over_time(0.5, memory_bytes[5m])",
  "last_over_time(memory_bytes[5m])",
  "day_of_month(timestamp(memory_bytes))",
];

const sameValue: (a: number, b: number) => boolean = (
  a: number,
  b: number,
): boolean => {
  return a === b || (Number.isNaN(a) && Number.isNaN(b));
};

describe("a range query answers at every step what an instant query at that time answers", () => {
  test.each(EXPRESSIONS)("%s", async (expression: string) => {
    const engine: PromQLEngine = new PromQLEngine(new MemorySource(DATA));
    const range: Map<
      string,
      { labels: PromQLLabels; points: Map<number, number> }
    > = byKey(await engine.rangeQuery(expression, START_MS, END_MS, STEP_MS));
    let points: number = 0;

    for (let timeMs: number = START_MS; timeMs <= END_MS; timeMs += STEP_MS) {
      const instant: PromQLQueryResult = await engine.instantQuery(
        expression,
        timeMs,
      );

      if (instant.resultType !== PromQLResultType.Vector) {
        throw new Error(`An instant query answered ${instant.resultType}.`);
      }

      for (const sample of instant.samples as Array<PromQLVectorResultSample>) {
        const series:
          | { labels: PromQLLabels; points: Map<number, number> }
          | undefined = range.get(promQLLabelsKey(sample.labels));

        expect(series).toBeDefined();
        expect(series!.labels).toEqual(sample.labels);
        expect(
          sameValue(series!.points.get(timeMs) as number, sample.value),
        ).toBe(true);
        points++;
      }
    }

    // And nothing besides: every point of the range query was an instant query's.
    let rangePoints: number = 0;

    for (const series of range.values()) {
      rangePoints += series.points.size;
    }

    expect(rangePoints).toBe(points);
    expect(points).toBeGreaterThan(0);
  });

  test("the same query asked twice of one engine answers the same", async () => {
    const engine: PromQLEngine = new PromQLEngine(new MemorySource(DATA));
    const query: string =
      "sum by (job) (rate(requests_total[2m])) / on (job) group_left count by (job) (memory_bytes)";

    expect(await engine.rangeQuery(query, START_MS, END_MS, STEP_MS)).toEqual(
      await engine.rangeQuery(query, START_MS, END_MS, STEP_MS),
    );
  });
});

describe("a series' labels are worked out once, however many steps (#12708)", () => {
  interface Work {
    withoutName: number;
    keys: number;
    signatures: number;
  }

  // How much label work a range query does at `steps` steps.
  const workAt: (query: string, steps: number) => Promise<Work> = async (
    query: string,
    steps: number,
  ): Promise<Work> => {
    const withoutName: SpyInstance<typeof PromQLLabelsModule.dropMetricName> =
      jest.spyOn(PromQLLabelsModule, "dropMetricName");
    const keys: SpyInstance<typeof PromQLLabelsModule.promQLLabelsKey> =
      jest.spyOn(PromQLLabelsModule, "promQLLabelsKey");
    const signatures: SpyInstance<
      typeof PromQLLabelsModule.promQLMatchSignature
    > = jest.spyOn(PromQLLabelsModule, "promQLMatchSignature");

    try {
      await new PromQLEngine(new MemorySource(DATA)).rangeQuery(
        query,
        END_MS - (steps - 1) * 15000,
        END_MS,
        15000,
      );

      return {
        withoutName: withoutName.mock.calls.length,
        keys: keys.mock.calls.length,
        signatures: signatures.mock.calls.length,
      };
    } finally {
      withoutName.mockRestore();
      keys.mockRestore();
      signatures.mockRestore();
    }
  };

  test("sum by (job) (rate(...)): rate()'s labels, the duplicate check's keys and the groups once a series", async () => {
    const query: string = "sum by (job) (rate(requests_total[2m]))";
    const ten: Work = await workAt(query, 10);
    const sixty: Work = await workAt(query, 60);

    // Eight counters: one copy without the name each, at 10 steps or 60.
    expect(ten.withoutName).toBe(8);
    expect(sixty).toEqual(ten);
  });

  test("a match's signatures and labels, and histogram_quantile()'s buckets, once a series", async () => {
    for (const query of [
      "requests_total / on (instance) group_left (team) instance_info",
      "histogram_quantile(0.9, sum by (le, job) (rate(latency_bucket[2m])))",
      'label_replace(rate(requests_total[2m]), "short", "$1", "instance", "(.).*")',
    ]) {
      expect(await workAt(query, 60)).toEqual(await workAt(query, 10));
    }
  });
});

describe("an error is the same error", () => {
  test("two series that differ only by their name: the duplicate check names their labels, once one step has both", async () => {
    const engine: PromQLEngine = new PromQLEngine(
      new MemorySource([
        {
          labels: { __name__: "x_total", job: "api" },
          samples: every30s((index: number): number => {
            return index;
          }),
        },
        {
          labels: { __name__: "y_total", job: "api" },
          // From 10 minutes on.
          samples: every30s((index: number): number => {
            return index;
          }).filter((sample: [number, number]): boolean => {
            return sample[0] >= 600;
          }),
        },
      ]),
    );
    const query: string = 'rate({__name__=~"x_total|y_total"}[2m])';

    // Before y_total starts, the steps answer.
    await expect(
      engine.rangeQuery(query, START_MS, 9 * 60 * 1000, STEP_MS),
    ).resolves.toBeDefined();

    // Once it has, the range is refused, as each step is.
    await expect(
      engine.rangeQuery(query, START_MS, END_MS, STEP_MS),
    ).rejects.toThrow(
      new PromQLError(
        'Two series in the result have the same labels, {job="api"}. Aggregate them (sum by (...)), or keep a label that tells them apart.',
      ),
    );
    await expect(engine.instantQuery(query, END_MS)).rejects.toThrow(
      'Two series in the result have the same labels, {job="api"}.',
    );
  });
});

describe("PromQLLabelSets", () => {
  const LABELS: PromQLLabels = {
    __name__: "requests_total",
    job: "api",
    ["__proto__"]: "p",
  };

  test("a label set's key is promQLLabelsKey's, worked out once", () => {
    const labelSets: PromQLLabelSets = new PromQLLabelSets();
    const keys: SpyInstance<typeof PromQLLabelsModule.promQLLabelsKey> =
      jest.spyOn(PromQLLabelsModule, "promQLLabelsKey");

    try {
      expect(labelSets.keyOf(LABELS)).toBe(promQLLabelsKey(LABELS));
      expect(labelSets.keyOf(LABELS)).toBe(promQLLabelsKey(LABELS));
      // Twice by the test itself, once by the label sets.
      expect(keys).toHaveBeenCalledTimes(3);
      // Another object with the same labels is another label set, with the same key.
      expect(labelSets.keyOf({ ...LABELS })).toBe(labelSets.keyOf(LABELS));
    } finally {
      keys.mockRestore();
    }
  });

  test("a label set without its name is dropMetricName's, and one object each time", () => {
    const labelSets: PromQLLabelSets = new PromQLLabelSets();
    const without: PromQLLabels = labelSets.withoutMetricName(LABELS);

    expect(without).toEqual(dropMetricName(LABELS));
    expect(Object.keys(without)).toEqual(["job", "__proto__"]);
    expect(labelSets.withoutMetricName(LABELS)).toBe(without);
    // A label set with no name is itself, as dropMetricName answers.
    expect(labelSets.withoutMetricName(without)).toBe(without);
  });

  test("what a node makes is made once a label set, apart for each node and use", () => {
    const labelSets: PromQLLabelSets = new PromQLLabelSets();
    const node: PromQLExpression = parsePromQL("sum(x)");
    const other: PromQLExpression = parsePromQL("sum(x)");
    let made: number = 0;
    const make: (labels: PromQLLabels) => string = (
      labels: PromQLLabels,
    ): string => {
      made++;
      return `made ${labels["job"]}`;
    };

    expect(labelSets.madeBy(node, "group", make)(LABELS)).toBe("made api");
    expect(labelSets.madeBy(node, "group", make)(LABELS)).toBe("made api");
    expect(made).toBe(1);

    // Another use of the node, or another node, makes its own.
    labelSets.madeBy(node, "signature", make)(LABELS);
    labelSets.madeBy(other, "group", make)(LABELS);
    expect(made).toBe(3);

    // The first make of a node and use is the one kept.
    expect(
      labelSets.madeBy(node, "group", (): string => {
        return "another";
      })(LABELS),
    ).toBe("made api");
  });

  test("a make that throws keeps nothing: it is asked again, and throws again", () => {
    const labelSets: PromQLLabelSets = new PromQLLabelSets();
    let asked: number = 0;
    const failing: (labels: PromQLLabels) => string = labelSets.madeBy(
      parsePromQL('label_replace(x, "a", "b", "c", "d")'),
      "replace",
      (): string => {
        asked++;
        throw new PromQLError("too much work");
      },
    );

    expect(() => {
      return failing(LABELS);
    }).toThrow("too much work");
    expect(() => {
      return failing(LABELS);
    }).toThrow("too much work");
    expect(asked).toBe(2);
  });

  test("a function called without the evaluation's label sets still answers", () => {
    const call: PromQLExpression = parsePromQL("abs(x)");
    const value: PromQLEvalValue = evaluatePromQLFunction(call as PromQLCall, {
      timestampMs: 60000,
      evaluate: (): PromQLEvalValue => {
        return {
          type: PromQLValueType.InstantVector,
          samples: [{ labels: LABELS, value: -2, timestampMs: 60000 }],
        };
      },
    });

    expect(value).toEqual({
      type: PromQLValueType.InstantVector,
      samples: [
        { labels: dropMetricName(LABELS), value: 2, timestampMs: 60000 },
      ],
    });
  });
});
