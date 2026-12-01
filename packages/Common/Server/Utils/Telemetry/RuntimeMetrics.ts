import {
  monitorEventLoopDelay,
  IntervalHistogram,
  performance,
  PerformanceObserver,
  EventLoopUtilization,
  constants as perfConstants,
} from "perf_hooks";
import v8 from "v8";
import type { Attributes, ObservableResult } from "@opentelemetry/api";
import Telemetry, { TelemetryHistogram } from "../Telemetry";
import logger from "../Logger";

/**
 * Process-level runtime metrics (memory, V8 heap limits, CPU, event-loop lag
 * & utilization, GC pauses, active resources, uptime).
 *
 * Most gauges are observable so they are sampled at export time rather than
 * continuously; GC pauses are recorded via PerformanceObserver when available.
 * Registered once per process from `Telemetry.init()`.
 *
 * Metric names follow the OpenTelemetry semantic conventions for Node.js
 * process and runtime metrics where they exist.
 */
export default class RuntimeMetrics {
  private static initialized: boolean = false;

  private static lastCpuUsage: NodeJS.CpuUsage | null = null;
  private static lastCpuSampleTimestampNs: bigint | null = null;
  private static lastEventLoopUtilization: EventLoopUtilization | null = null;

  private static eventLoopHistogram: IntervalHistogram | null = null;
  private static gcObserver: PerformanceObserver | null = null;

  public static readonly GC_DURATION_BUCKETS_IN_MS: ReadonlyArray<number> = [
    0.5, 1, 2, 5, 10, 25, 50, 100, 250, 500, 1000,
  ];

  public static init(): void {
    if (this.initialized) {
      return;
    }

    if (!Telemetry.isMetricsEnabled()) {
      return;
    }

    try {
      this.startEventLoopMonitor();

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.heap.used",
        description: "V8 heap memory currently in use.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.memoryUsage().heapUsed);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.heap.total",
        description: "Total size of allocated V8 heap.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.memoryUsage().heapTotal);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.rss",
        description:
          "Resident set size — total memory allocated to the Node.js process.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.memoryUsage().rss);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.external",
        description:
          "Memory used by C++ objects bound to JavaScript objects managed by V8.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.memoryUsage().external);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.array_buffers",
        description:
          "Memory allocated for ArrayBuffers and SharedArrayBuffers, including Node.js Buffers.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.memoryUsage().arrayBuffers);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.heap.limit",
        description: "Maximum V8 heap size limit configured for this process.",
        unit: "By",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(v8.getHeapStatistics().heap_size_limit);
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.memory.heap.utilization",
        description:
          "Fraction of the V8 heap size limit currently in use (0 to 1).",
        unit: "1",
        callback: (result: ObservableResult<Attributes>) => {
          const limit: number = v8.getHeapStatistics().heap_size_limit;
          if (limit > 0) {
            const ratio: number = process.memoryUsage().heapUsed / limit;
            if (Number.isFinite(ratio)) {
              result.observe(ratio);
            }
          }
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.cpu.utilization",
        description:
          "Fraction of a single CPU core used by this Node.js process since the last sample (0-1, may exceed 1 on multi-core).",
        unit: "1",
        callback: (result: ObservableResult<Attributes>) => {
          const utilization: number = this.sampleCpuUtilization();
          if (Number.isFinite(utilization)) {
            result.observe(utilization);
          }
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.eventloop.lag",
        description:
          "Event loop scheduling delay (mean, p99 and max over the sampling interval).",
        unit: "ms",
        callback: (result: ObservableResult<Attributes>) => {
          if (!this.eventLoopHistogram) {
            return;
          }

          const meanMs: number = this.eventLoopHistogram.mean / 1e6;
          const p99Ms: number = this.eventLoopHistogram.percentile(99) / 1e6;
          const maxMs: number = this.eventLoopHistogram.max / 1e6;

          if (Number.isFinite(meanMs)) {
            result.observe(meanMs, { quantile: "mean" });
          }
          if (Number.isFinite(p99Ms)) {
            result.observe(p99Ms, { quantile: "p99" });
          }
          if (Number.isFinite(maxMs)) {
            result.observe(maxMs, { quantile: "max" });
          }

          this.eventLoopHistogram.reset();
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.eventloop.utilization",
        description:
          "Fraction of time the Node.js event loop spent active since the last sample (0 to 1).",
        unit: "1",
        callback: (result: ObservableResult<Attributes>) => {
          const utilization: number = this.sampleEventLoopUtilization();
          if (Number.isFinite(utilization)) {
            result.observe(utilization);
          }
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.active_resources",
        description:
          "Number of active Node.js handles and resources keeping the event loop alive.",
        unit: "1",
        callback: (result: ObservableResult<Attributes>) => {
          if (typeof process.getActiveResourcesInfo === "function") {
            result.observe(process.getActiveResourcesInfo().length);
          }
        },
      });

      Telemetry.getObservableGauge({
        name: "process.runtime.nodejs.uptime",
        description: "Time elapsed since the Node.js process started.",
        unit: "s",
        callback: (result: ObservableResult<Attributes>) => {
          result.observe(process.uptime());
        },
      });

      this.startGcObserver();

      this.initialized = true;
    } catch (err) {
      logger.error("Failed to initialize Node.js runtime metrics");
      logger.error(err);
    }
  }

  public static shutdown(): void {
    try {
      if (this.eventLoopHistogram) {
        this.eventLoopHistogram.disable();
        this.eventLoopHistogram = null;
      }

      if (this.gcObserver) {
        this.gcObserver.disconnect();
        this.gcObserver = null;
      }
    } catch {
      // Never fail shutdown because of runtime metric cleanup.
    }
  }

  private static startEventLoopMonitor(): void {
    if (this.eventLoopHistogram) {
      return;
    }

    /*
     * Resolution in milliseconds (the API expects nanoseconds via internal
     * resolution, but `monitorEventLoopDelay` accepts a millisecond value).
     */
    this.eventLoopHistogram = monitorEventLoopDelay({ resolution: 20 });
    this.eventLoopHistogram.enable();
  }

  private static startGcObserver(): void {
    if (
      this.gcObserver ||
      typeof PerformanceObserver !== "function" ||
      typeof Telemetry.getHistogram !== "function"
    ) {
      return;
    }

    try {
      const gcDuration: TelemetryHistogram = Telemetry.getHistogram({
        name: "process.runtime.nodejs.gc.duration",
        description:
          "Duration of V8 garbage collection pauses, partitioned by GC kind.",
        unit: "ms",
        explicitBucketBoundaries: [...this.GC_DURATION_BUCKETS_IN_MS],
      });

      const observer: PerformanceObserver = new PerformanceObserver(
        (list: PerformanceObserverEntryList): void => {
          for (const entry of list.getEntries()) {
            const detail: { kind?: number } | undefined = (
              entry as { detail?: { kind?: number } }
            ).detail;
            const gcType: string = this.gcKindName(detail?.kind);

            if (Number.isFinite(entry.duration) && entry.duration >= 0) {
              gcDuration.record(entry.duration, { "gc.type": gcType });
            }
          }
        },
      );

      observer.observe({ entryTypes: ["gc"] });
      this.gcObserver = observer;
    } catch {
      // GC PerformanceObserver is best-effort (may be unavailable in test doubles).
    }
  }

  private static gcKindName(kind: number | undefined): string {
    if (kind === undefined || !perfConstants) {
      return "unknown";
    }

    switch (kind) {
      case perfConstants.NODE_PERFORMANCE_GC_MINOR:
        return "minor";
      case perfConstants.NODE_PERFORMANCE_GC_MAJOR:
        return "major";
      case perfConstants.NODE_PERFORMANCE_GC_INCREMENTAL:
        return "incremental";
      case perfConstants.NODE_PERFORMANCE_GC_WEAKCB:
        return "weakcb";
      default:
        return "unknown";
    }
  }

  private static sampleEventLoopUtilization(): number {
    if (
      !performance ||
      typeof performance.eventLoopUtilization !== "function"
    ) {
      return 0;
    }

    const current: EventLoopUtilization = performance.eventLoopUtilization();

    if (!this.lastEventLoopUtilization) {
      this.lastEventLoopUtilization = current;
      return 0;
    }

    const delta: EventLoopUtilization = performance.eventLoopUtilization(
      current,
      this.lastEventLoopUtilization,
    );
    this.lastEventLoopUtilization = current;

    return Number.isFinite(delta.utilization) ? delta.utilization : 0;
  }

  private static sampleCpuUtilization(): number {
    const nowNs: bigint = process.hrtime.bigint();
    const usage: NodeJS.CpuUsage = process.cpuUsage();

    if (!this.lastCpuUsage || !this.lastCpuSampleTimestampNs) {
      this.lastCpuUsage = usage;
      this.lastCpuSampleTimestampNs = nowNs;
      return 0;
    }

    const elapsedNs: bigint = nowNs - this.lastCpuSampleTimestampNs;
    const elapsedMicros: number = Number(elapsedNs / BigInt(1000));

    if (elapsedMicros <= 0) {
      return 0;
    }

    const userDelta: number = usage.user - this.lastCpuUsage.user;
    const systemDelta: number = usage.system - this.lastCpuUsage.system;
    const utilization: number = (userDelta + systemDelta) / elapsedMicros;

    this.lastCpuUsage = usage;
    this.lastCpuSampleTimestampNs = nowNs;

    return utilization;
  }
}
