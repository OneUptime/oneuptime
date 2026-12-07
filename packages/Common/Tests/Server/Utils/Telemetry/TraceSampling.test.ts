import { describe, expect, test } from "@jest/globals";
import {
  Context,
  Link,
  ROOT_CONTEXT,
  SpanContext,
  SpanKind,
  trace,
  TraceFlags,
} from "@opentelemetry/api";
import { AWSXRayIdGenerator } from "@opentelemetry/id-generator-aws-xray";
import {
  SamplingDecision,
  TraceIdRatioBasedSampler,
} from "@opentelemetry/sdk-trace-base";
import TraceSampling, {
  DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
  DEFAULT_TRACES_SAMPLE_RATIO,
  INGEST_TRACES_SAMPLE_RATIO_SETTING,
  isTraceIdUnderRatio,
  normalizeSampleRatio,
  OneUptimeTraceSampler,
  readSampleRatio,
  readTraceSampleRatios,
  TRACES_SAMPLE_RATIO_SETTING,
  withAlwaysSample,
  withRootSampleRatio,
} from "../../../../Server/Utils/Telemetry/TraceSampling";

/*
 * Which of OneUptime's own traces are kept (#12167). The sampler decides
 * where a trace starts and every span of it follows, so these tests pin each
 * rule on its own: the ratios and how they are read, the decision on a trace
 * id (and that it is OpenTelemetry's own), and each kind of parent a span can
 * have - none, a local one, a caller's, a link, or a call that must always be
 * recorded.
 */

const ids: AWSXRayIdGenerator = new AWSXRayIdGenerator();

function spanContext(data: {
  sampled: boolean;
  isRemote?: boolean;
  traceId?: string;
}): SpanContext {
  return {
    traceId: data.traceId || ids.generateTraceId(),
    spanId: ids.generateSpanId(),
    traceFlags: data.sampled ? TraceFlags.SAMPLED : TraceFlags.NONE,
    isRemote: Boolean(data.isRemote),
  };
}

function under(parent: SpanContext): Context {
  return trace.setSpanContext(ROOT_CONTEXT, parent);
}

function decide(
  sampler: OneUptimeTraceSampler,
  data?: { context?: Context; traceId?: string; links?: Array<Link> },
): boolean {
  return (
    sampler.shouldSample(
      data?.context || ROOT_CONTEXT,
      data?.traceId || ids.generateTraceId(),
      "span",
      SpanKind.INTERNAL,
      {},
      data?.links || [],
    ).decision === SamplingDecision.RECORD_AND_SAMPLED
  );
}

// How many of `count` new traces a sampler keeps.
function keptOf(
  count: number,
  sampler: OneUptimeTraceSampler,
  context: Context = ROOT_CONTEXT,
): number {
  let kept: number = 0;

  for (let index: number = 0; index < count; index++) {
    if (decide(sampler, { context })) {
      kept++;
    }
  }

  return kept;
}

describe("reading a ratio", () => {
  test.each([
    [undefined, 0.3, 0.3],
    ["", 0.3, 0.3],
    ["   ", 0.3, 0.3],
    ["0.25", 1, 0.25],
    [" 0.5 ", 1, 0.5],
    ["0", 1, 0],
    ["1", 0.1, 1],
    ["1e-3", 1, 0.001],
    // A percentage keeps everything rather than nothing.
    ["10", 0.1, 1],
    ["-1", 0.1, 0],
    ["ten", 0.1, 0.1],
    ["NaN", 0.1, 0.1],
    ["Infinity", 0.1, 0.1],
  ])(
    "%p with a default of %p reads %p",
    (raw: string | undefined, defaultRatio: number, expected: number) => {
      expect(readSampleRatio(raw, defaultRatio)).toBe(expected);
    },
  );

  test("a value that is not a number is the default; a number is held to 0..1", () => {
    expect(normalizeSampleRatio(undefined, 0.4)).toBe(0.4);
    expect(normalizeSampleRatio("0.5", 0.4)).toBe(0.4);
    expect(normalizeSampleRatio(Number.NaN, 0.4)).toBe(0.4);
    expect(normalizeSampleRatio(2, 0.4)).toBe(1);
    expect(normalizeSampleRatio(-2, 0.4)).toBe(0);
    expect(normalizeSampleRatio(0.75, 0.4)).toBe(0.75);
  });

  test("every request, job and cron run, and one ingest request in ten, by default", () => {
    expect(DEFAULT_TRACES_SAMPLE_RATIO).toBe(1);
    expect(DEFAULT_INGEST_TRACES_SAMPLE_RATIO).toBe(0.1);
    expect(readTraceSampleRatios({})).toEqual({
      traces: 1,
      ingestTraces: 0.1,
    });
  });

  test("the settings are read from their own variables", () => {
    expect(TRACES_SAMPLE_RATIO_SETTING).toBe(
      "OPENTELEMETRY_TRACES_SAMPLE_RATIO",
    );
    expect(INGEST_TRACES_SAMPLE_RATIO_SETTING).toBe(
      "OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO",
    );
    expect(
      readTraceSampleRatios({
        OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0.2",
        OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "0.01",
      }),
    ).toEqual({ traces: 0.2, ingestTraces: 0.01 });
  });
});

describe("the decision on a trace id", () => {
  test("is OpenTelemetry's own TraceIdRatioBasedSampler's, between 0 and 1", () => {
    for (const ratio of [0.001, 0.01, 0.1, 0.25, 0.5, 0.9, 0.999]) {
      const sdk: TraceIdRatioBasedSampler = new TraceIdRatioBasedSampler(ratio);

      for (let index: number = 0; index < 2_000; index++) {
        const traceId: string = ids.generateTraceId();

        expect({
          traceId,
          ratio,
          kept: isTraceIdUnderRatio(traceId, ratio),
        }).toEqual({
          traceId,
          ratio,
          kept:
            sdk.shouldSample(ROOT_CONTEXT, traceId).decision ===
            SamplingDecision.RECORD_AND_SAMPLED,
        });
      }
    }
  });

  test("1 keeps every trace, the one whose parts XOR to 0xffffffff included", () => {
    const edge: string = "ffffffff000000000000000000000000";

    // The SDK's own sampler leaves this one out at 1.
    expect(
      new TraceIdRatioBasedSampler(1).shouldSample(ROOT_CONTEXT, edge).decision,
    ).toBe(SamplingDecision.NOT_RECORD);
    expect(isTraceIdUnderRatio(edge, 1)).toBe(true);
  });

  test("0 keeps none", () => {
    expect(isTraceIdUnderRatio("00000000000000000000000000000001", 0)).toBe(
      false,
    );
  });

  test("an id that is not one is never kept below 1", () => {
    expect(isTraceIdUnderRatio("00000000000000000000000000000000", 0.5)).toBe(
      false,
    );
    expect(isTraceIdUnderRatio("not-a-trace-id", 0.5)).toBe(false);
    expect(isTraceIdUnderRatio("abc", 0.999)).toBe(false);
  });

  test("is the same every time for one trace id, so every process decides alike", () => {
    const traceId: string = ids.generateTraceId();
    const first: boolean = isTraceIdUnderRatio(traceId, 0.3);

    for (let index: number = 0; index < 10; index++) {
      expect(isTraceIdUnderRatio(traceId, 0.3)).toBe(first);
    }
  });

  test("keeps a trace under a lower ratio only if a higher one keeps it too", () => {
    for (let index: number = 0; index < 2_000; index++) {
      const traceId: string = ids.generateTraceId();

      if (isTraceIdUnderRatio(traceId, 0.1)) {
        expect(isTraceIdUnderRatio(traceId, 0.5)).toBe(true);
      }
    }
  });

  test("keeps about the ratio's share of AWS X-Ray trace ids", () => {
    let kept: number = 0;

    for (let index: number = 0; index < 10_000; index++) {
      if (isTraceIdUnderRatio(ids.generateTraceId(), 0.1)) {
        kept++;
      }
    }

    // 1,000 expected; the standard deviation is 30.
    expect(kept).toBeGreaterThan(850);
    expect(kept).toBeLessThan(1_150);
  });
});

describe("a new trace", () => {
  test("is kept at the traces ratio", () => {
    expect(
      keptOf(1_000, new OneUptimeTraceSampler({ traces: 1, ingestTraces: 0 })),
    ).toBe(1_000);
    expect(
      keptOf(1_000, new OneUptimeTraceSampler({ traces: 0, ingestTraces: 1 })),
    ).toBe(0);

    const tenth: number = keptOf(
      5_000,
      new OneUptimeTraceSampler({ traces: 0.1, ingestTraces: 1 }),
    );

    expect(tenth).toBeGreaterThan(380);
    expect(tenth).toBeLessThan(620);
  });

  test("started where a ratio of its own is set - an ingest request - is kept at that ratio", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 0.1,
    });

    expect(keptOf(1_000, sampler, withRootSampleRatio(ROOT_CONTEXT, 0))).toBe(
      0,
    );

    const tenth: number = keptOf(
      5_000,
      sampler,
      withRootSampleRatio(ROOT_CONTEXT, 0.1),
    );

    expect(tenth).toBeGreaterThan(380);
    expect(tenth).toBeLessThan(620);
  });
});

describe("a span with a parent in this process", () => {
  test("follows its parent, whatever the ratios", () => {
    const keepNothing: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0,
      ingestTraces: 0,
    });
    const keepEverything: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 1,
    });

    expect(
      decide(keepNothing, { context: under(spanContext({ sampled: true })) }),
    ).toBe(true);
    expect(
      decide(keepEverything, {
        context: under(spanContext({ sampled: false })),
      }),
    ).toBe(false);
  });

  test("of a request kept at its own ratio follows the request, not the ratio", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 0,
    });

    expect(
      decide(sampler, {
        context: withRootSampleRatio(under(spanContext({ sampled: true })), 0),
      }),
    ).toBe(true);
  });
});

describe("a request that continues a caller's trace", () => {
  test("is not traced when the caller did not trace it", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 1,
    });

    expect(
      decide(sampler, {
        context: under(spanContext({ sampled: false, isRemote: true })),
      }),
    ).toBe(false);
  });

  test("is kept at the traces ratio when the caller kept it - the Dashboard's browser telemetry keeps every call", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0.1,
      ingestTraces: 1,
    });
    let kept: number = 0;

    for (let index: number = 0; index < 5_000; index++) {
      const caller: SpanContext = spanContext({
        sampled: true,
        isRemote: true,
      });

      if (
        decide(sampler, { context: under(caller), traceId: caller.traceId })
      ) {
        kept++;
      }
    }

    expect(kept).toBeGreaterThan(380);
    expect(kept).toBeLessThan(620);
  });

  test("is decided on the caller's trace id, as the caller's own OneUptime process decided it", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0.3,
      ingestTraces: 1,
    });

    for (let index: number = 0; index < 500; index++) {
      const caller: SpanContext = spanContext({
        sampled: true,
        isRemote: true,
      });

      expect(
        decide(sampler, { context: under(caller), traceId: caller.traceId }),
      ).toBe(isTraceIdUnderRatio(caller.traceId, 0.3));
    }
  });

  test("a probe's collection, an ingest request its caller traced, is kept at the traces ratio, not the ingest one", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 0,
    });

    expect(
      decide(sampler, {
        context: withRootSampleRatio(
          under(spanContext({ sampled: true, isRemote: true })),
          0,
        ),
      }),
    ).toBe(true);
  });
});

describe("a trace linked to the work that caused it - a job, a batch", () => {
  test("is kept when that work was, whatever the ratio", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0,
      ingestTraces: 0,
    });

    expect(
      decide(sampler, {
        links: [{ context: spanContext({ sampled: true }) }],
      }),
    ).toBe(true);
  });

  test("is not kept when that work was not, whatever the ratio", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 1,
      ingestTraces: 1,
    });

    expect(
      decide(sampler, {
        links: [
          { context: spanContext({ sampled: false }) },
          { context: spanContext({ sampled: false }) },
        ],
      }),
    ).toBe(false);
  });

  test("a batch is kept when any of its submissions was", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0,
      ingestTraces: 0,
    });

    expect(
      decide(sampler, {
        links: [
          { context: spanContext({ sampled: false }) },
          { context: spanContext({ sampled: true }) },
          { context: spanContext({ sampled: false }) },
        ],
      }),
    ).toBe(true);
  });

  test("a link that is not a valid span context is no link: the ratio decides", () => {
    const invalid: SpanContext = {
      traceId: "00000000000000000000000000000000",
      spanId: "0000000000000000",
      traceFlags: TraceFlags.SAMPLED,
    };

    expect(
      decide(new OneUptimeTraceSampler({ traces: 0, ingestTraces: 0 }), {
        links: [{ context: invalid }],
      }),
    ).toBe(false);
    expect(
      decide(new OneUptimeTraceSampler({ traces: 1, ingestTraces: 1 }), {
        links: [{ context: invalid }],
      }),
    ).toBe(true);
  });
});

describe("a call that must always be recorded", () => {
  test("is kept whatever the ratio and whatever its parent", () => {
    const sampler: OneUptimeTraceSampler = new OneUptimeTraceSampler({
      traces: 0,
      ingestTraces: 0,
    });

    expect(decide(sampler, { context: withAlwaysSample(ROOT_CONTEXT) })).toBe(
      true,
    );
    expect(
      decide(sampler, {
        context: withAlwaysSample(under(spanContext({ sampled: false }))),
      }),
    ).toBe(true);
    expect(
      decide(sampler, {
        context: withAlwaysSample(ROOT_CONTEXT),
        links: [{ context: spanContext({ sampled: false }) }],
      }),
    ).toBe(true);
  });
});

describe("the sampler Telemetry.init hands the SDK", () => {
  test("is OneUptime's, at the ratios the environment sets", () => {
    const sampler: OneUptimeTraceSampler | undefined =
      TraceSampling.createSampler({
        OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0.5",
        OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "0.05",
      }) as OneUptimeTraceSampler | undefined;

    expect(sampler).toBeInstanceOf(OneUptimeTraceSampler);
    expect(sampler!.getRatios()).toEqual({ traces: 0.5, ingestTraces: 0.05 });
    expect(sampler!.toString()).toBe(
      "OneUptimeTraceSampler{traces=0.5, ingestTraces=0.05}",
    );
    // The middleware reads the same ingest ratio the sampler was built with.
    expect(TraceSampling.getIngestTracesSampleRatio()).toBe(0.05);
  });

  test("is the operator's own when OTEL_TRACES_SAMPLER names one: the SDK builds it", () => {
    expect(
      TraceSampling.createSampler({
        OTEL_TRACES_SAMPLER: "parentbased_traceidratio",
        OTEL_TRACES_SAMPLER_ARG: "0.2",
        OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0.5",
      }),
    ).toBeUndefined();
  });

  test("is OneUptime's when OTEL_TRACES_SAMPLER is set but empty", () => {
    expect(
      TraceSampling.createSampler({ OTEL_TRACES_SAMPLER: "  " }),
    ).toBeInstanceOf(OneUptimeTraceSampler);
  });

  test("keeps the defaults with nothing set", () => {
    TraceSampling.resetRatios({});

    expect(TraceSampling.getRatios()).toEqual({
      traces: 1,
      ingestTraces: 0.1,
    });

    TraceSampling.resetRatios();
  });
});
