import {
  Attributes,
  Context,
  createContextKey,
  isSpanContextValid,
  Link,
  SpanContext,
  SpanKind,
  trace,
  TraceFlags,
} from "@opentelemetry/api";
import {
  Sampler,
  SamplingDecision,
  SamplingResult,
} from "@opentelemetry/sdk-trace-base";
import Dictionary from "../../../Types/Dictionary";

/*
 * WHICH OF ONEUPTIME'S OWN TRACES ARE KEPT (#12167).
 *
 * With a span exporter installed, every request, job and cron run used to be
 * traced in full: a span for each of thousands of decorated calls, each
 * copied, queued and encoded on the main thread. Telemetry ingest is most of
 * the traffic, all alike, and one ingest request's job alone ends thousands
 * of spans - which, sent to a OneUptime project, are ingest again.
 *
 * Two settings, read once at startup:
 *
 *   OPENTELEMETRY_TRACES_SAMPLE_RATIO          requests, jobs, cron runs (1)
 *   OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO   telemetry ingest (0.1)
 *
 * The decision is made where a trace starts and every span of the trace
 * follows it, so a trace is kept whole or not at all:
 *
 *   - a child of a span in this process follows its parent;
 *   - a request that continues a caller's trace is kept when the caller
 *     kept it AND the trace id falls under the ratio. The decision is
 *     deterministic on the trace id (as TraceIdRatioBasedSampler's), so
 *     every OneUptime process with the same ratio decides alike, and the
 *     Dashboard's browser telemetry, which marks every API call as kept,
 *     is kept at the ratio too;
 *   - a job or a batch, which starts a trace of its own LINKED to the work
 *     that caused it (QueueJobTraceContext, TelemetryFanInWriter), is kept
 *     when that work was kept: the job of a request that was not traced is
 *     not traced either, and the job of one that was, is;
 *   - anything else is a new trace, kept at its ratio: the ingest ratio for
 *     a telemetry ingest request (TraceContextPropagation), the traces
 *     ratio for everything else;
 *   - a call that must always be recorded (OneUptime AI's own calls, whose
 *     spans are what its AI usage and cost budgets count) is kept whatever
 *     the ratio - see CaptureSpan's alwaysRecord.
 *
 * OTEL_TRACES_SAMPLER, when set, is the operator's own choice: the SDK
 * builds that sampler, and these settings are not read.
 */

export const TRACES_SAMPLE_RATIO_SETTING: string =
  "OPENTELEMETRY_TRACES_SAMPLE_RATIO";

export const INGEST_TRACES_SAMPLE_RATIO_SETTING: string =
  "OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO";

// OpenTelemetry's own sampler setting. When set, it wins.
export const OTEL_TRACES_SAMPLER_SETTING: string = "OTEL_TRACES_SAMPLER";

/*
 * Every request, job and cron run, as before: the traces an operator reads
 * to see why one request was slow or failed.
 */
export const DEFAULT_TRACES_SAMPLE_RATIO: number = 1;

/*
 * One telemetry ingest request in ten: they are most of the traffic and
 * alike, and ten percent of them still shows how ingest spends its time.
 */
export const DEFAULT_INGEST_TRACES_SAMPLE_RATIO: number = 0.1;

export interface TraceSampleRatios {
  traces: number;
  ingestTraces: number;
}

/*
 * The ratio a new trace started in this context is kept at, when it is not
 * the traces ratio: TraceContextPropagation sets the ingest ratio here for a
 * telemetry ingest request's SERVER span.
 */
const ROOT_SAMPLE_RATIO_KEY: symbol = createContextKey(
  "oneuptime.trace.root_sample_ratio",
);

// A span started in this context is kept whatever the ratio.
const ALWAYS_SAMPLE_KEY: symbol = createContextKey(
  "oneuptime.trace.always_sample",
);

const SAMPLED: SamplingResult = Object.freeze({
  decision: SamplingDecision.RECORD_AND_SAMPLED,
});

const NOT_SAMPLED: SamplingResult = Object.freeze({
  decision: SamplingDecision.NOT_RECORD,
});

const HEX_DIGITS_PER_PART: number = 8;
const TRACE_ID_HEX_LENGTH: number = 32;
const VALID_TRACE_ID: RegExp = /^[0-9a-f]{32}$/i;
const ALL_ZERO_TRACE_ID: string = "00000000000000000000000000000000";

/*
 * A ratio from a setting: a number from 0 to 1. Empty is the default; so is
 * anything that is not a number. A number outside 0..1 is held to it, so a
 * percentage written as 10 keeps everything rather than nothing.
 */
export function readSampleRatio(
  raw: string | undefined,
  defaultRatio: number,
): number {
  const trimmed: string = (raw || "").trim();

  if (!trimmed) {
    return defaultRatio;
  }

  return normalizeSampleRatio(Number(trimmed), defaultRatio);
}

// A ratio held to 0..1; anything that is not a number is `defaultRatio`.
export function normalizeSampleRatio(
  value: unknown,
  defaultRatio: number,
): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return defaultRatio;
  }

  return Math.min(1, Math.max(0, value));
}

export function readTraceSampleRatios(
  env: Dictionary<string | undefined>,
): TraceSampleRatios {
  return {
    traces: readSampleRatio(
      env[TRACES_SAMPLE_RATIO_SETTING],
      DEFAULT_TRACES_SAMPLE_RATIO,
    ),
    ingestTraces: readSampleRatio(
      env[INGEST_TRACES_SAMPLE_RATIO_SETTING],
      DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
    ),
  };
}

/*
 * Whether a trace id falls under a ratio, exactly as OpenTelemetry's own
 * TraceIdRatioBasedSampler decides it - so a process sampling with
 * OTEL_TRACES_SAMPLER=traceidratio keeps the same traces - except at the
 * ends: 1 keeps every trace (the SDK's leaves out the one in 2^32 whose parts
 * XOR to 0xffffffff), 0 none. The id's four 32-bit parts are XORed together
 * and compared with ratio x 0xffffffff. AWSXRayIdGenerator's ids start with
 * a timestamp; the other three parts are random, and so is their XOR with it.
 */
export function isTraceIdUnderRatio(traceId: string, ratio: number): boolean {
  if (ratio >= 1) {
    return true;
  }

  if (ratio <= 0) {
    return false;
  }

  if (!VALID_TRACE_ID.test(traceId) || traceId === ALL_ZERO_TRACE_ID) {
    return false;
  }

  let accumulated: number = 0;

  for (
    let index: number = 0;
    index < TRACE_ID_HEX_LENGTH;
    index += HEX_DIGITS_PER_PART
  ) {
    accumulated =
      (accumulated ^
        parseInt(traceId.slice(index, index + HEX_DIGITS_PER_PART), 16)) >>>
      0;
  }

  return accumulated < Math.floor(ratio * 0xffffffff);
}

function isSampled(spanContext: SpanContext): boolean {
  return (spanContext.traceFlags & TraceFlags.SAMPLED) === TraceFlags.SAMPLED;
}

// A context whose new traces are kept at `ratio` rather than the traces ratio.
export function withRootSampleRatio(context: Context, ratio: number): Context {
  return context.setValue(ROOT_SAMPLE_RATIO_KEY, ratio);
}

// A context whose spans are kept whatever the ratio.
export function withAlwaysSample(context: Context): Context {
  return context.setValue(ALWAYS_SAMPLE_KEY, true);
}

export class OneUptimeTraceSampler implements Sampler {
  private readonly ratios: TraceSampleRatios;

  public constructor(ratios: TraceSampleRatios) {
    this.ratios = {
      traces: normalizeSampleRatio(ratios.traces, DEFAULT_TRACES_SAMPLE_RATIO),
      ingestTraces: normalizeSampleRatio(
        ratios.ingestTraces,
        DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
      ),
    };
  }

  public getRatios(): TraceSampleRatios {
    return { ...this.ratios };
  }

  public shouldSample(
    context: Context,
    traceId: string,
    _spanName: string,
    _spanKind: SpanKind,
    _attributes: Attributes,
    links: Array<Link>,
  ): SamplingResult {
    if (context.getValue(ALWAYS_SAMPLE_KEY) === true) {
      return SAMPLED;
    }

    const parent: SpanContext | undefined = trace.getSpanContext(context);

    if (parent && isSpanContextValid(parent)) {
      if (!parent.isRemote) {
        return isSampled(parent) ? SAMPLED : NOT_SAMPLED;
      }

      // The caller chose not to trace this: neither does OneUptime.
      if (!isSampled(parent)) {
        return NOT_SAMPLED;
      }

      return isTraceIdUnderRatio(traceId, this.ratios.traces)
        ? SAMPLED
        : NOT_SAMPLED;
    }

    const validLinks: Array<Link> = (links || []).filter(
      (link: Link): boolean => {
        return Boolean(link?.context) && isSpanContextValid(link.context);
      },
    );

    if (validLinks.length > 0) {
      return validLinks.some((link: Link): boolean => {
        return isSampled(link.context);
      })
        ? SAMPLED
        : NOT_SAMPLED;
    }

    const rootRatio: unknown = context.getValue(ROOT_SAMPLE_RATIO_KEY);

    return isTraceIdUnderRatio(
      traceId,
      normalizeSampleRatio(rootRatio, this.ratios.traces),
    )
      ? SAMPLED
      : NOT_SAMPLED;
  }

  public toString(): string {
    return `OneUptimeTraceSampler{traces=${this.ratios.traces}, ingestTraces=${this.ratios.ingestTraces}}`;
  }
}

export default class TraceSampling {
  private static ratios: TraceSampleRatios | null = null;

  // The ratios this process samples its traces at, read once.
  public static getRatios(): TraceSampleRatios {
    if (!this.ratios) {
      this.ratios = readTraceSampleRatios(process.env);
    }

    return this.ratios;
  }

  // Test seam: read the ratios again (from `env`, or process.env lazily).
  public static resetRatios(env?: Dictionary<string | undefined>): void {
    this.ratios = env ? readTraceSampleRatios(env) : null;
  }

  /*
   * The sampler Telemetry.init hands the SDK: OneUptime's own, unless
   * OTEL_TRACES_SAMPLER names one, which the SDK then builds itself.
   */
  public static createSampler(
    env: Dictionary<string | undefined> = process.env,
  ): Sampler | undefined {
    if ((env[OTEL_TRACES_SAMPLER_SETTING] || "").trim()) {
      return undefined;
    }

    this.ratios = readTraceSampleRatios(env);

    return new OneUptimeTraceSampler(this.ratios);
  }

  // The ratio a telemetry ingest request's new trace is kept at.
  public static getIngestTracesSampleRatio(): number {
    return this.getRatios().ingestTraces;
  }
}
