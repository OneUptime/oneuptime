import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  Attributes,
  Context,
  context,
  Link,
  propagation,
  Span,
  SpanKind,
  trace,
} from "@opentelemetry/api";
import { AsyncLocalStorageContextManager } from "@opentelemetry/context-async-hooks";
import { W3CTraceContextPropagator } from "@opentelemetry/core";
import { AWSXRayIdGenerator } from "@opentelemetry/id-generator-aws-xray";
import {
  BasicTracerProvider,
  InMemorySpanExporter,
  ReadableSpan,
  Sampler,
  SamplingResult,
  SimpleSpanProcessor,
} from "@opentelemetry/sdk-trace-base";
import { EventEmitter } from "events";
import CaptureSpan from "../../../../Server/Utils/Telemetry/CaptureSpan";
import TraceContextPropagation from "../../../../Server/Utils/Telemetry/TraceContextPropagation";
import TraceSampling from "../../../../Server/Utils/Telemetry/TraceSampling";
import QueueJobTraceContext from "../../../../Server/Utils/Telemetry/QueueJobTraceContext";
import { isTracingDatabaseCalls } from "../../../../Server/Utils/Telemetry/DatabaseClientSpan";
import Telemetry from "../../../../Server/Utils/Telemetry";
import logger from "../../../../Server/Utils/Logger";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import { SELF_TELEMETRY_HEADER } from "../../../../Types/SelfMonitoring/SelfMonitoring";
import {
  ExpressRequest,
  ExpressResponse,
} from "../../../../Server/Utils/Express";

/*
 * OneUptime's own traces, sampled (#12167), end to end: requests through the
 * real SERVER-span middleware, decorated methods through the real
 * @CaptureSpan, a real tracer, context manager and W3C propagator, and the
 * sampler Telemetry.init builds - at the ratios each test sets.
 *
 * What the issue asked, each a test below:
 *   - 1,000 authenticated API requests export about ratio x 1,000 traces,
 *     each whole;
 *   - a request that is not kept creates no span in its decorated methods;
 *   - OTLP ingest is not traced at 100% by default, and Dashboard API calls
 *     carrying the browser's "sampled" traceparent are kept at the ratio.
 * And what must not change: a thrown value is still reported once, kept
 * trace or not; OneUptime AI's own calls are always recorded; a job is
 * traced when the request that queued it was.
 */

jest.mock("../../../../Server/Utils/Logger");

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    DisableTelemetry: false,
  };
});

// The sampler of the test at hand, behind the one provider the API allows.
class SamplerOfTheTest implements Sampler {
  public current: Sampler = TraceSampling.createSampler({})!;

  public shouldSample(
    parentContext: Context,
    traceId: string,
    spanName: string,
    spanKind: SpanKind,
    attributes: Attributes,
    links: Array<Link>,
  ): SamplingResult {
    return this.current.shouldSample(
      parentContext,
      traceId,
      spanName,
      spanKind,
      attributes,
      links,
    );
  }

  public toString(): string {
    return this.current.toString();
  }
}

const sampler: SamplerOfTheTest = new SamplerOfTheTest();
const exporter: InMemorySpanExporter = new InMemorySpanExporter();
const provider: BasicTracerProvider = new BasicTracerProvider({
  sampler: sampler,
  idGenerator: new AWSXRayIdGenerator(),
  spanProcessors: [new SimpleSpanProcessor(exporter)],
});
const contextManager: AsyncLocalStorageContextManager =
  new AsyncLocalStorageContextManager();
const ids: AWSXRayIdGenerator = new AWSXRayIdGenerator();

// Sample at these ratios, as Telemetry.init does from the environment.
function sampleAt(env: Dictionary<string>): void {
  sampler.current = TraceSampling.createSampler(env)!;
}

// A method decorated as TypeScript decorates a static one of `className`.
function decorated(
  className: string,
  methodName: string,
  fn: (...args: Array<any>) => any,
  options?: Parameters<typeof CaptureSpan>[0],
): (...args: Array<any>) => any {
  const host: Record<string, unknown> = {
    [className]: class {},
  };
  const descriptor: TypedPropertyDescriptor<any> = { value: fn };

  CaptureSpan(options)(host[className], methodName, descriptor);

  return descriptor.value;
}

// What an authenticated API request runs: auth, then a service read.
const readSession: () => Promise<string> = decorated(
  "UserMiddleware",
  "readRequestSession",
  async (): Promise<string> => {
    return "session";
  },
);
const decodeToken: () => string = decorated(
  "JSONWebToken",
  "decode",
  (): string => {
    return "claims";
  },
);
const isUserBlocked: () => Promise<boolean> = decorated(
  "UserService",
  "isUserBlocked",
  async (): Promise<boolean> => {
    return false;
  },
);
const authenticate: () => Promise<void> = decorated(
  "UserMiddleware",
  "getUserMiddleware",
  async (): Promise<void> => {
    await readSession();
    decodeToken();
    await isUserBlocked();
  },
);
const findMonitors: () => Promise<Array<string>> = decorated(
  "MonitorService",
  "findBy",
  async (): Promise<Array<string>> => {
    return ["monitor"];
  },
);

async function apiRequestWork(): Promise<void> {
  await authenticate();
  await findMonitors();
}

// A kept request's SERVER span and the five decorated calls it makes.
const SPANS_PER_REQUEST: number = 6;

interface FakeResponse extends EventEmitter {
  statusCode: number;
}

// One request through the SERVER-span middleware, `work` inside it.
async function serve(data: {
  path: string;
  method?: string;
  headers?: Dictionary<string>;
  work: () => Promise<void>;
}): Promise<{ response: FakeResponse }> {
  const request: ExpressRequest = {
    method: data.method || "POST",
    path: data.path,
    hostname: "oneuptime.example.com",
    protocol: "https",
    headers: data.headers || {},
  } as unknown as ExpressRequest;
  const response: FakeResponse = new EventEmitter() as FakeResponse;
  response.statusCode = 200;

  await new Promise<void>(
    (resolve: () => void, reject: (error: unknown) => void) => {
      TraceContextPropagation.incomingRequestMiddleware(
        request,
        response as unknown as ExpressResponse,
        () => {
          data.work().then(resolve, reject);
        },
      );
    },
  );

  response.emit("finish");

  return { response };
}

function spans(): Array<ReadableSpan> {
  return exporter.getFinishedSpans();
}

function serverRoots(): Array<ReadableSpan> {
  return spans().filter((span: ReadableSpan): boolean => {
    return span.kind === SpanKind.SERVER;
  });
}

// Every exported span's parent was exported too: no trace is sent in part.
function expectWholeTraces(): void {
  const exported: Set<string> = new Set(
    spans().map((span: ReadableSpan): string => {
      return span.spanContext().spanId;
    }),
  );

  for (const span of spans()) {
    if (span.parentSpanContext && !span.parentSpanContext.isRemote) {
      expect({
        span: span.name,
        parentExported: exported.has(span.parentSpanContext.spanId),
      }).toEqual({ span: span.name, parentExported: true });
    }
  }
}

function sampledTraceparent(): string {
  return `00-${ids.generateTraceId()}-${ids.generateSpanId()}-01`;
}

let startActiveSpan: ReturnType<typeof jest.spyOn>;

beforeAll(() => {
  contextManager.enable();
  context.setGlobalContextManager(contextManager);
  propagation.setGlobalPropagator(new W3CTraceContextPropagator());
  trace.setGlobalTracerProvider(provider);
});

afterAll(() => {
  trace.disable();
  propagation.disable();
  context.disable();
});

beforeEach(() => {
  exporter.reset();
  sampleAt({});
  jest.spyOn(Telemetry, "isSpanExportEnabled").mockReturnValue(true);
  startActiveSpan = jest.spyOn(Telemetry, "startActiveSpan");
  TraceContextPropagation.setActiveOverride(true);
});

afterEach(() => {
  jest.restoreAllMocks();
  (logger.error as jest.Mock).mockClear();
  TraceContextPropagation.setActiveOverride(null);
  TraceSampling.resetRatios();
});

describe("authenticated API requests", () => {
  test("every one is traced whole by default, as before", async () => {
    for (let index: number = 0; index < 200; index++) {
      await serve({ path: "/api/monitor/get-list", work: apiRequestWork });
    }

    expect(serverRoots()).toHaveLength(200);
    // The SERVER span and the five decorated calls of each.
    expect(spans()).toHaveLength(200 * SPANS_PER_REQUEST);
    expectWholeTraces();
  });

  test("1,000 of them export about ratio x 1,000 traces, each whole", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0.1" });

    for (let index: number = 0; index < 1_000; index++) {
      await serve({ path: "/api/monitor/get-list", work: apiRequestWork });
    }

    const kept: number = serverRoots().length;

    // 100 expected; the standard deviation is 9.5.
    expect(kept).toBeGreaterThan(60);
    expect(kept).toBeLessThan(140);
    // A kept request is kept with all its calls; the rest send nothing.
    expect(spans()).toHaveLength(kept * SPANS_PER_REQUEST);
    expectWholeTraces();
  });

  test("one that is not kept makes no span in its decorated methods", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0" });

    const { response } = await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        await apiRequestWork();

        // The request still runs inside its (non-recording) span.
        expect(trace.getActiveSpan()?.isRecording()).toBe(false);
        // So its datastore calls are not traced either.
        expect(isTracingDatabaseCalls()).toBe(false);
      },
    });

    expect(spans()).toEqual([]);
    // No decorated method started a span: not even a non-recording one.
    expect(startActiveSpan).not.toHaveBeenCalled();
    // And nothing waits for the response to name or end the span.
    expect(response.listenerCount("finish")).toBe(0);
  });

  test("one that is kept traces its datastore calls", async () => {
    await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        expect(isTracingDatabaseCalls()).toBe(true);
      },
    });
  });

  test("Dashboard calls carrying the browser's sampled traceparent are kept at the ratio, in the browser's trace", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0.1" });

    const browserTraces: Set<string> = new Set();

    for (let index: number = 0; index < 1_000; index++) {
      const traceparent: string = sampledTraceparent();
      browserTraces.add(traceparent.split("-")[1]!);

      await serve({
        path: "/api/monitor/get-list",
        headers: { traceparent },
        work: apiRequestWork,
      });
    }

    const kept: Array<ReadableSpan> = serverRoots();

    expect(kept.length).toBeGreaterThan(60);
    expect(kept.length).toBeLessThan(140);

    for (const span of kept) {
      expect(browserTraces.has(span.spanContext().traceId)).toBe(true);
      expect(span.parentSpanContext?.isRemote).toBe(true);
    }

    expectWholeTraces();
  });

  test("a caller that did not trace the request is not overruled", async () => {
    for (let index: number = 0; index < 50; index++) {
      await serve({
        path: "/api/monitor/get-list",
        headers: {
          traceparent: `00-${ids.generateTraceId()}-${ids.generateSpanId()}-00`,
        },
        work: apiRequestWork,
      });
    }

    expect(spans()).toEqual([]);
  });
});

describe("telemetry ingest requests", () => {
  const INGEST_PATHS: Array<string> = [
    "/otlp/v1/traces",
    "/telemetry/otlp/v1/logs",
    "/otlp/v1/metrics",
  ];

  test("are not traced at 100% by default: one in ten", async () => {
    for (let index: number = 0; index < 1_500; index++) {
      await serve({
        path: INGEST_PATHS[index % INGEST_PATHS.length]!,
        work: apiRequestWork,
      });
    }

    const kept: number = serverRoots().length;

    // 150 expected; the standard deviation is 11.6.
    expect(kept).toBeGreaterThan(100);
    expect(kept).toBeLessThan(200);
    expectWholeTraces();
  });

  test("are kept at the ingest ratio the operator set, while API requests keep theirs", async () => {
    sampleAt({
      OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1",
      OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "0",
    });

    for (let index: number = 0; index < 100; index++) {
      await serve({ path: "/otlp/v1/traces", work: apiRequestWork });
    }

    expect(spans()).toEqual([]);

    await serve({ path: "/api/monitor/get-list", work: apiRequestWork });

    expect(serverRoots()).toHaveLength(1);
  });

  test("a probe's collection, which its probe traced, follows the probe's trace, not the ingest ratio", async () => {
    sampleAt({
      OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1",
      OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "0",
    });

    await serve({
      path: "/probe/vmware/collection",
      headers: { traceparent: sampledTraceparent() },
      work: apiRequestWork,
    });

    expect(serverRoots()).toHaveLength(1);
  });
});

/*
 * OneUptime sending its own telemetry to the project that watches it
 * (#12833): each request is marked, and tracing one would be more telemetry
 * to send, as another request.
 */
describe("OneUptime's own telemetry, sent to itself", () => {
  const SELF: Dictionary<string> = { [SELF_TELEMETRY_HEADER]: "true" };

  test("is never traced, at any ratio, nor is the job it queues", async () => {
    sampleAt({
      OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1",
      OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "1",
    });

    const queued: Array<JSONObject> = [];
    const queueAJob: () => Promise<void> = async (): Promise<void> => {
      await apiRequestWork();
      queued.push(QueueJobTraceContext.addToJobData({ projectId: "p" }));
    };

    await serve({ path: "/otlp/v1/traces", headers: SELF, work: queueAJob });
    await serve({
      path: "/telemetry/otlp/v1/logs",
      headers: SELF,
      work: queueAJob,
    });

    expect(queued).toHaveLength(2);

    for (const jobData of queued) {
      const enqueuedBy: Link | null =
        QueueJobTraceContext.takeFromJobData(jobData);

      await Telemetry.startActiveSpan<Promise<void>>({
        name: "worker.job Telemetry/ProcessTelemetry",
        options: {
          root: true,
          kind: SpanKind.CONSUMER,
          ...(enqueuedBy ? { links: [enqueuedBy] } : {}),
        },
        fn: async (span: Span): Promise<void> => {
          span.end();
        },
      });
    }

    expect(spans()).toEqual([]);
  });

  test("the mark changes nothing outside telemetry ingest", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1" });

    await serve({
      path: "/api/monitor/get-list",
      headers: SELF,
      work: apiRequestWork,
    });

    expect(serverRoots()).toHaveLength(1);
  });

  test("any other ingest request is kept at the ingest ratio, as before", async () => {
    sampleAt({
      OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1",
      OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "1",
    });

    await serve({
      path: "/otlp/v1/traces",
      headers: { [SELF_TELEMETRY_HEADER]: "false" },
      work: apiRequestWork,
    });

    expect(serverRoots()).toHaveLength(1);
  });
});

describe("a thrown value in a trace that is not kept", () => {
  beforeEach(() => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0" });
  });

  test("is still reported once, as one in a kept trace is, and reaches the caller as it was thrown", async () => {
    const boom: Error = new Error("failed three frames down");

    const inner: () => Promise<void> = decorated(
      "Inner",
      "fail",
      async (): Promise<void> => {
        throw boom;
      },
    );
    const middle: () => Promise<void> = decorated(
      "Middle",
      "call",
      async (): Promise<void> => {
        await inner();
      },
    );
    const outer: () => void = decorated("Outer", "call", (): void => {
      void middle;
    });
    const outerAsync: () => Promise<void> = decorated(
      "Outer",
      "callAsync",
      async (): Promise<void> => {
        outer();
        await middle();
      },
    );

    let caught: unknown = undefined;

    await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        try {
          await outerAsync();
        } catch (error) {
          caught = error;
        }
      },
    });

    expect(caught).toBe(boom);
    expect(spans()).toEqual([]);
    expect(logger.error).toHaveBeenCalledTimes(1);
    expect(logger.error).toHaveBeenCalledWith(boom);
  });

  test("a synchronous throw is reported once too", async () => {
    const boom: Error = new Error("sync failure");
    const inner: () => void = decorated("Inner", "failSync", (): void => {
      throw boom;
    });
    const outer: () => void = decorated("Outer", "callSync", (): void => {
      inner();
    });

    await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        expect(() => {
          return outer();
        }).toThrow(boom);
      },
    });

    expect(spans()).toEqual([]);
    expect(logger.error).toHaveBeenCalledTimes(1);
  });

  test("is reported exactly as often in a kept trace", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1" });

    const boom: Error = new Error("kept trace failure");
    const inner: () => Promise<void> = decorated(
      "Inner",
      "failKept",
      async (): Promise<void> => {
        throw boom;
      },
    );
    const outer: () => Promise<void> = decorated(
      "Outer",
      "callKept",
      async (): Promise<void> => {
        await inner();
      },
    );

    await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        await expect(outer()).rejects.toBe(boom);
      },
    });

    expect(spans().length).toBe(3);
    expect(logger.error).toHaveBeenCalledTimes(1);
  });

  test("a returned value passes through untouched", async () => {
    const value: JSONObject = { answer: 42 };
    const read: () => Promise<JSONObject> = decorated(
      "Service",
      "read",
      async (): Promise<JSONObject> => {
        return value;
      },
    );
    const readSync: () => JSONObject = decorated(
      "Service",
      "readSync",
      function (this: { value: JSONObject }): JSONObject {
        return this.value;
      },
    );

    await serve({
      path: "/api/monitor/get-list",
      work: async (): Promise<void> => {
        expect(await read()).toBe(value);
        expect(readSync.call({ value })).toBe(value);
      },
    });
  });
});

describe("OneUptime AI's own calls", () => {
  const callModel: () => Promise<string> = decorated(
    "AIService",
    "executeWithLogging",
    async (): Promise<string> => {
      // What the call does inside its span is traced with it.
      await readSession();
      return "answer";
    },
    { alwaysRecord: true },
  );

  test("are recorded in a request that is not kept, as a trace of their own linked to the request", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0" });

    let requestTraceId: string | undefined = undefined;

    await serve({
      path: "/api/copilot/ask",
      work: async (): Promise<void> => {
        requestTraceId = trace.getActiveSpan()?.spanContext().traceId;
        expect(await callModel()).toBe("answer");
      },
    });

    const call: ReadableSpan | undefined = spans().find(
      (span: ReadableSpan): boolean => {
        return span.name === "AIService.executeWithLogging";
      },
    );

    expect(call).toBeDefined();
    expect(call!.parentSpanContext).toBeUndefined();
    expect(call!.spanContext().traceId).not.toBe(requestTraceId);
    expect(
      call!.links.map((link: Link) => {
        return link.context.traceId;
      }),
    ).toEqual([requestTraceId]);

    // Its own work is in its trace, and nothing of the request is sent.
    expect(
      spans().map((span: ReadableSpan): string => {
        return span.name;
      }),
    ).toEqual([
      "UserMiddleware.readRequestSession",
      "AIService.executeWithLogging",
    ]);
    expectWholeTraces();
  });

  test("are recorded with no trace around them at all", async () => {
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0" });

    expect(await callModel()).toBe("answer");

    const call: ReadableSpan | undefined = spans().find(
      (span: ReadableSpan): boolean => {
        return span.name === "AIService.executeWithLogging";
      },
    );

    expect(call).toBeDefined();
    expect(call!.links).toEqual([]);
  });

  test("stay in the request's trace when the request is kept", async () => {
    await serve({
      path: "/api/copilot/ask",
      work: async (): Promise<void> => {
        await callModel();
      },
    });

    const server: ReadableSpan = serverRoots()[0]!;
    const call: ReadableSpan | undefined = spans().find(
      (span: ReadableSpan): boolean => {
        return span.name === "AIService.executeWithLogging";
      },
    );

    expect(call!.parentSpanContext?.spanId).toBe(server.spanContext().spanId);
    expect(call!.links).toEqual([]);
  });
});

describe("a job", () => {
  // What QueueWorker does with a job's data: a root span linked to its enqueuer.
  async function runJob(data: JSONObject): Promise<void> {
    const enqueuedBy: Link | null = QueueJobTraceContext.takeFromJobData(data);

    await Telemetry.startActiveSpan<Promise<void>>({
      name: "worker.job Telemetry/ProcessTelemetry",
      options: {
        root: true,
        kind: SpanKind.CONSUMER,
        ...(enqueuedBy ? { links: [enqueuedBy] } : {}),
      },
      fn: async (span: Span): Promise<void> => {
        try {
          await findMonitors();
        } finally {
          span.end();
        }
      },
    });
  }

  test("queued by an ingest request that is not traced is not traced either", async () => {
    sampleAt({
      OPENTELEMETRY_TRACES_SAMPLE_RATIO: "1",
      OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO: "0",
    });

    let jobData: JSONObject = {};

    await serve({
      path: "/otlp/v1/traces",
      work: async (): Promise<void> => {
        jobData = QueueJobTraceContext.addToJobData({ projectId: "p" });
      },
    });

    await runJob(jobData);

    expect(spans()).toEqual([]);
  });

  test("queued by a request that is traced is traced, linked to it", async () => {
    let jobData: JSONObject = {};

    await serve({
      path: "/api/incident/create",
      work: async (): Promise<void> => {
        jobData = QueueJobTraceContext.addToJobData({ projectId: "p" });
      },
    });

    await runJob(jobData);

    const job: ReadableSpan | undefined = spans().find(
      (span: ReadableSpan): boolean => {
        return span.name === "worker.job Telemetry/ProcessTelemetry";
      },
    );

    expect(job).toBeDefined();
    expect(job!.links[0]?.context.traceId).toBe(
      serverRoots()[0]!.spanContext().traceId,
    );
    expect(
      spans().some((span: ReadableSpan): boolean => {
        return span.name === "MonitorService.findBy";
      }),
    ).toBe(true);
  });

  test("with nothing queuing it - a cron's - is kept at the traces ratio", async () => {
    await runJob({});

    expect(spans()).toHaveLength(2);

    exporter.reset();
    sampleAt({ OPENTELEMETRY_TRACES_SAMPLE_RATIO: "0" });

    await runJob({});

    expect(spans()).toEqual([]);
  });
});
