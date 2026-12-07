import PyroscopeAPI from "../../FeatureSet/Telemetry/API/Pyroscope";
import { CompatibleQueueUnavailableError } from "../../FeatureSet/Telemetry/Utils/Compatible/CompatibleIngestFailure";
import CompatibleTranslation, {
  CompatibleTranslationKind,
} from "../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator, {
  CompatibleTranslationPool,
} from "../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool";
import PyroscopeProfiles, {
  JFR_UNSUPPORTED_MESSAGE,
  PYROSCOPE_TOO_LARGE_MESSAGE,
} from "../../FeatureSet/Telemetry/Utils/Compatible/PyroscopeProfiles";
import OtelPayloadDecoder from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { OtelPayloadEncoding } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecompression";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";
import { UNEXPLAINED_ERROR_MESSAGES } from "Common/Types/Exception/UnexplainedError";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import http from "http";
import { AddressInfo } from "net";
import path from "path";
import protobuf from "protobufjs";
import zlib from "zlib";

/*
 * PYROSCOPE'S PROFILES ARE DECODED AND CONVERTED OFF THE REQUEST THREAD
 * (#12286).
 *
 * A profile posted to /pyroscope/ingest and a push to
 * /pyroscope/push.v1.PusherService/Push were inflated, pprof-decoded and
 * converted into OTLP on the App's request thread - tens of milliseconds of
 * synchronous CPU for an ordinary profile of a busy service, hundreds for a
 * large one - and that thread also answers OTLP and, on most installs, the
 * dashboard's API. They are translated in the compatible endpoints'
 * translation threads now (PyroscopeProfiles, CompatibleTranslation), and
 * queued as the OTLP JSON a thread staged, zstd-coded.
 *
 * Over real HTTP, through StartServer's middleware, the real Pyroscope
 * router, the real ingest guard and the real queue producer, each request
 * is sent with translation threads and with none (translated on the
 * request thread, as before), and must be answered the same - status, type
 * and body - and queue the same job: the same OTLP JSON, coding, size
 * counted and decode hint. Replaced: the key lookup and its stamp, the
 * refusal counter's writer, and Redis (the body store and Queue.addJob).
 * The threads are real, and run the TypeScript the App runs.
 */

// A thread compiles the TypeScript it runs as it starts.
jest.setTimeout(240_000);

const KEY: string = "12286000-0000-4000-8000-000000000001";
const BEARER: Record<string, string> = { authorization: `Bearer ${KEY}` };

const QUEUE_UNAVAILABLE: JSONObject = {
  message: "Telemetry queue unavailable. Please retry.",
};

const NOT_A_PROFILE: string =
  "Unable to parse profile payload. Send pprof (optionally gzipped) or folded/collapsed text (format=folded).";

const PROTO_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Telemetry",
  "ProtoFiles",
);

const PPROF: protobuf.Type = protobuf
  .loadSync(path.join(PROTO_DIR, "pprof", "profile.proto"))
  .lookupType("perftools.profiles.Profile");

const PUSH: protobuf.Type = protobuf
  .loadSync(path.join(PROTO_DIR, "pyroscope", "push.proto"))
  .lookupType("push.v1.PushRequest");

const NEVER_READY_THREAD: string = path.join(
  __dirname,
  "Compatible",
  "Fixtures",
  "TranslationThreadNeverReady.cjs",
);

// 2026-09-24T00:00:00Z, and a 10-second profile from then.
const CAPTURED_AT_NANOS: string = "1790208000000000000";
const CAPTURED_FOR_NANOS: string = "10000000000";
const FROM_SECONDS: string = "1790208000";
const UNTIL_SECONDS: string = "1790208010";

/*
 * ---------------------------------------------------------------------------
 * Profiles, as a Go service's CPU profile is shaped
 * ---------------------------------------------------------------------------
 */

interface ProfileShape {
  functions: number;
  locations: number;
  samples: number;
  depth: number;
}

const SMALL: ProfileShape = {
  functions: 40,
  locations: 60,
  samples: 50,
  depth: 8,
};

// A busy service's 10 seconds: about 400 KiB of pprof, 70 KiB gzipped.
const TYPICAL: ProfileShape = {
  functions: 1500,
  locations: 2500,
  samples: 3000,
  depth: 25,
};

function cpuProfile(
  shape: ProfileShape,
  seed: number,
  timed: boolean = true,
): Buffer {
  const random: SeededRandom = seededRandom(seed);
  const stringTable: Array<string> = [""];
  const index: (text: string) => number = (text: string): number => {
    stringTable.push(text);
    return stringTable.length - 1;
  };

  const samplesType: JSONObject = {
    type: index("samples"),
    unit: index("count"),
  };
  const cpuType: JSONObject = {
    type: index("cpu"),
    unit: index("nanoseconds"),
  };
  const functions: Array<JSONObject> = [];

  for (let id: number = 1; id <= shape.functions; id++) {
    functions.push({
      id: id,
      name: index(
        `github.com/acme/checkout/internal/pkg${id % 40}.(*Handler${id % 17}).Method${id}`,
      ),
      filename: index(
        `/go/src/github.com/acme/checkout/internal/pkg${id % 40}/file${id % 23}.go`,
      ),
      startLine: 10 + (id % 300),
    });
  }

  const locations: Array<JSONObject> = [];

  for (let id: number = 1; id <= shape.locations; id++) {
    locations.push({
      id: id,
      mappingId: 1,
      address: 0x400000 + id * 16,
      line: [
        { functionId: 1 + random(shape.functions), line: 20 + random(500) },
      ],
    });
  }

  const traceKey: number = index("trace_id");
  const spanKey: number = index("span_id");
  const endpointKey: number = index("endpoint");
  const samples: Array<JSONObject> = [];

  for (
    let sampleIndex: number = 0;
    sampleIndex < shape.samples;
    sampleIndex++
  ) {
    const depth: number = Math.max(
      3,
      Math.floor(shape.depth / 2) + random(shape.depth),
    );
    const locationId: Array<number> = [];

    for (let frame: number = 0; frame < depth; frame++) {
      locationId.push(1 + random(shape.locations));
    }

    const count: number = 1 + random(20);
    const sample: JSONObject = {
      locationId: locationId,
      value: [count, count * 10_000_000],
    };

    // Some samples carry trace context and a label, as pyroscope-go's do.
    if (random(10) === 0) {
      sample["label"] = [
        { key: traceKey, str: index("4bf92f3577b34da6a3ce929d0e0e4736") },
        {
          key: spanKey,
          str: index(
            random(2 ** 31)
              .toString(16)
              .padStart(16, "0"),
          ),
        },
        { key: endpointKey, str: index(`/api/v1/orders/${random(5)}`) },
      ];
    }

    samples.push(sample);
  }

  const profile: JSONObject = {
    sampleType: [samplesType, cpuType],
    sample: samples,
    mapping: [
      {
        id: 1,
        memoryStart: 0x400000,
        memoryLimit: 0x2000000,
        filename: index("/usr/local/bin/checkout"),
      },
    ],
    location: locations,
    function: functions,
    stringTable: stringTable,
    periodType: cpuType,
    period: 10_000_000,
  };

  if (timed) {
    profile["timeNanos"] = CAPTURED_AT_NANOS;
    profile["durationNanos"] = CAPTURED_FOR_NANOS;
  }

  return Buffer.from(PPROF.encode(PPROF.fromObject(profile)).finish());
}

function gzip(bytes: Buffer): Buffer {
  return zlib.gzipSync(bytes as unknown as Uint8Array);
}

// Inflates to past the 32 MiB a profile may: about 32 KiB as sent.
function bomb(): Buffer {
  return gzip(Buffer.alloc(32 * 1024 * 1024 + 1));
}

type Labels = Array<[string, string]>;

function pushOf(
  series: Array<{ labels: Labels; profiles: Array<Buffer> }>,
): Buffer {
  return Buffer.from(
    PUSH.encode(
      PUSH.fromObject({
        series: series.map(
          (entry: { labels: Labels; profiles: Array<Buffer> }) => {
            return {
              labels: entry.labels.map(([name, value]: [string, string]) => {
                return { name: name, value: value };
              }),
              samples: entry.profiles.map((profile: Buffer) => {
                return { rawProfile: profile };
              }),
            };
          },
        ),
      }),
    ).finish(),
  );
}

const ALLOY_LABELS: Labels = [
  ["__name__", "process_cpu"],
  ["service_name", "checkout"],
  ["service_namespace", "shop"],
];

// /ingest's multipart form, as pyroscope-go posts it.
function multipartOf(profile: Buffer): {
  contentType: string;
  body: Buffer;
} {
  const boundary: string = "pyroscope-12286-boundary";

  return {
    contentType: `multipart/form-data; boundary=${boundary}`,
    body: Buffer.concat([
      Buffer.from(
        `--${boundary}\r\nContent-Disposition: form-data; name="profile"; filename="profile.pprof"\r\nContent-Type: application/octet-stream\r\n\r\n`,
      ),
      profile,
      Buffer.from(`\r\n--${boundary}--\r\n`),
    ] as Array<Uint8Array>),
  };
}

/*
 * ---------------------------------------------------------------------------
 * Requests, and what they are answered and queue
 * ---------------------------------------------------------------------------
 */

interface ProfileRequest {
  path: string;
  headers: Record<string, string>;
  body: Buffer;
}

function upload(
  query: string,
  body: Buffer,
  headers?: Record<string, string>,
): ProfileRequest {
  return {
    path: `/pyroscope/ingest?${query}`,
    headers: {
      "content-type": "application/octet-stream",
      ...BEARER,
      ...(headers || {}),
    },
    body: body,
  };
}

function connectPush(body: Buffer): ProfileRequest {
  return {
    path: "/pyroscope/push.v1.PusherService/Push",
    headers: {
      "content-type": "application/proto",
      "connect-protocol-version": "1",
      ...BEARER,
    },
    body: body,
  };
}

const WINDOW: string = `from=${FROM_SECONDS}&until=${UNTIL_SECONDS}`;

interface Answer {
  status: number;
  contentType: string | null;
  body: string;
}

interface QueuedJob {
  type: unknown;
  productType: unknown;
  bodyFormat: unknown;
  bodyEncoding: unknown;
  ingestBytes: unknown;
  decodeSizeHint: unknown;
  requestHeaders: unknown;
  // The body as stored, and the OTLP JSON the worker reads from it.
  stored: Buffer;
  json: string;
}

let server: http.Server;
let port: number;
let previousPool: CompatibleTranslationPool;
let stored: Map<string, Buffer> = new Map<string, Buffer>();
let jobs: Array<QueuedJob> = [];
let queueBehaviour: "take" | "refuse" = "take";
let markUsed: SpyInstance<typeof TelemetryIngestionKeyService.markUsed> | null =
  null;

const inline: CompatibleTranslationPool = new CompatibleTranslationPool({
  threads: 0,
});
const threaded: CompatibleTranslationPool = new CompatibleTranslationPool({
  threads: 2,
});

function policy(): TelemetryIngestionKeyPolicy {
  return {
    ingestionKeyId: new ObjectID("12286000-0000-4000-8000-000000000002"),
    projectId: new ObjectID("12286000-0000-4000-8000-000000000003"),
    keyType: TelemetryIngestionKeyType.Server,
    allowedOrigins: [],
    pinnedServiceName: null,
    isEnabled: true,
    expiresAt: null,
    requestsPerMinuteLimit: null,
    ingestionBudgets: null,
  };
}

function send(request: ProfileRequest): Promise<Answer> {
  return new Promise<Answer>(
    (resolve: (answer: Answer) => void, reject: (error: Error) => void) => {
      const outgoing: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: port,
          method: "POST",
          path: request.path,
          headers: {
            ...request.headers,
            "content-length": String(request.body.length),
          },
        },
        (response: http.IncomingMessage): void => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer): void => {
            chunks.push(chunk);
          });
          response.on("end", (): void => {
            resolve({
              status: response.statusCode ?? 0,
              contentType: response.headers["content-type"] ?? null,
              body: Buffer.concat(chunks as Array<Uint8Array>).toString("utf8"),
            });
          });
        },
      );

      outgoing.on("error", reject);
      outgoing.end(request.body);
    },
  );
}

/*
 * What a translation stamps as "now" (a profile that names no time of its
 * own), and a profile's id, which is random: the two runs are moments
 * apart, so these are compared as what they are, not by their digits.
 */
const NOW_WINDOW_NANOS: bigint = BigInt(60 * 60) * BigInt(1_000_000_000);
const UNIX_NANOS: RegExp = /^\d{16,20}$/;

function isNow(value: string): boolean {
  if (!UNIX_NANOS.test(value)) {
    return false;
  }

  const delta: bigint = BigInt(value) - BigInt(Date.now()) * BigInt(1_000_000);

  return delta < NOW_WINDOW_NANOS && delta > -NOW_WINDOW_NANOS;
}

function normalized(value: unknown, key: string = ""): unknown {
  if (Array.isArray(value)) {
    return value.map((item: unknown) => {
      return normalized(item, key);
    });
  }

  if (value && typeof value === "object") {
    const result: Record<string, unknown> = {};

    for (const [name, item] of Object.entries(value)) {
      result[name] = name === "profileId" ? "<id>" : normalized(item, name);
    }

    return result;
  }

  if (typeof value === "string" && key.endsWith("UnixNano") && isNow(value)) {
    return "<now>";
  }

  return value;
}

// An unexplained error's answer names the request it was: not compared.
function withoutReference(body: string): string {
  try {
    const reference: unknown = (JSON.parse(body) as JSONObject)["reference"];

    if (typeof reference === "string" && reference) {
      return body.split(reference).join("<reference>");
    }
  } catch {
    // Not JSON: compared as it is.
  }

  return body;
}

interface Outcome {
  status: number;
  contentType: string | null;
  body: string;
  jobs: Array<JSONObject>;
}

async function run(request: ProfileRequest): Promise<Outcome> {
  jobs = [];

  const answer: Answer = await send(request);

  return {
    status: answer.status,
    contentType: answer.contentType,
    body: withoutReference(answer.body),
    jobs: jobs.map((job: QueuedJob): JSONObject => {
      return {
        type: job.type,
        productType: job.productType,
        bodyFormat: job.bodyFormat,
        bodyEncoding: job.bodyEncoding,
        ingestBytes: job.ingestBytes,
        decodeSizeHint: job.decodeSizeHint,
        requestHeaders: job.requestHeaders,
        json: normalized(JSON.parse(job.json)),
      } as JSONObject;
    }),
  };
}

/*
 * The request sent with no threads, then with threads: answered and queued
 * the same, and the threaded run neither translated nor decoded anything
 * on the request thread.
 */
async function both(request: ProfileRequest): Promise<Outcome> {
  CompatibleTranslator.usePool(inline);
  const inlineOutcome: Outcome = await run(request);

  const onRequestThread: Record<
    string,
    { calls: () => number; restore: () => void }
  > = {
    "CompatibleTranslation.translate": watch(
      jest.spyOn(CompatibleTranslation, "translate"),
    ),
    "PyroscopeProfiles.translateUpload": watch(
      jest.spyOn(PyroscopeProfiles, "translateUpload"),
    ),
    "PyroscopeProfiles.translatePush": watch(
      jest.spyOn(PyroscopeProfiles, "translatePush"),
    ),
    // Every protobuf decode: the push's, and the pprof's in it.
    "protobuf.Reader.create": watch(jest.spyOn(protobuf.Reader, "create")),
  };

  const calls: Record<string, number> = {};
  let threadedOutcome: Outcome;

  CompatibleTranslator.usePool(threaded);

  try {
    threadedOutcome = await run(request);
  } finally {
    CompatibleTranslator.usePool(inline);

    // Put back before anything is asserted, so one failure stays one.
    for (const [name, spy] of Object.entries(onRequestThread)) {
      calls[name] = spy.calls();
      spy.restore();
    }
  }

  expect(calls).toEqual({
    "CompatibleTranslation.translate": 0,
    "PyroscopeProfiles.translateUpload": 0,
    "PyroscopeProfiles.translatePush": 0,
    "protobuf.Reader.create": 0,
  });
  expect(threadedOutcome).toEqual(inlineOutcome);

  return inlineOutcome;
}

// A spy's calls so far, and putting back what it replaced.
function watch<T extends (...args: Array<never>) => unknown>(
  spy: SpyInstance<T>,
): { calls: () => number; restore: () => void } {
  return {
    calls: (): number => {
      return spy.mock.calls.length;
    },
    restore: (): void => {
      spy.mockRestore();
    },
  };
}

// Waits for what a test needs to have happened, for ten seconds at most.
async function until(condition: () => boolean, what: string): Promise<void> {
  for (let attempt: number = 0; attempt < 1000; attempt++) {
    if (condition()) {
      return;
    }

    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 10);
    });
  }

  throw new Error(`Gave up waiting for ${what}.`);
}

/*
 * ---------------------------------------------------------------------------
 * Setup
 * ---------------------------------------------------------------------------
 */

beforeAll(async () => {
  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest
    .spyOn(TelemetryIngestionKeyService, "getPolicyFromSecretKey")
    .mockImplementation(
      async (
        secretKey: string,
      ): Promise<TelemetryIngestionKeyPolicy | null> => {
        return secretKey === KEY ? policy() : null;
      },
    );
  markUsed = jest
    .spyOn(TelemetryIngestionKeyService, "markUsed")
    .mockResolvedValue(undefined);
  jest
    .spyOn(TelemetryIngestRefusalRecorder, "record")
    .mockImplementation((): void => {});
  jest
    .spyOn(TelemetryBodyStore, "storeBody")
    .mockImplementation(async (body: Buffer): Promise<string> => {
      const key: string = `telemetry:body:${ObjectID.generate().toString()}`;
      stored.set(key, Buffer.from(body));
      return key;
    });
  jest
    .spyOn(Queue, "addJob")
    .mockImplementation(
      async (
        queueName: QueueName,
        _jobId: string,
        _jobName: string,
        data: JSONObject,
      ): Promise<Awaited<ReturnType<typeof Queue.addJob>>> => {
        expect(queueName).toBe(QueueName.Telemetry);

        if (queueBehaviour === "refuse") {
          throw new Error("the queue is full");
        }

        const body: Buffer = stored.get(data["bodyKey"] as string)!;
        const json: Buffer = await OtelPayloadDecoder.decompress(
          body,
          data["bodyEncoding"] as OtelPayloadEncoding,
        );

        jobs.push({
          type: data["type"],
          productType: data["productType"],
          bodyFormat: data["bodyFormat"],
          bodyEncoding: data["bodyEncoding"],
          ingestBytes: data["ingestBytes"],
          decodeSizeHint: data["decodeSizeHint"],
          requestHeaders: data["requestHeaders"],
          stored: body,
          json: json.toString("utf8"),
        });

        return {} as Awaited<ReturnType<typeof Queue.addJob>>;
      },
    );

  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();
  app.use(["/telemetry", "/"], PyroscopeAPI);
  app.use(expressErrorHandler);

  previousPool = CompatibleTranslator.usePool(inline);

  server = http.createServer(app);
  await new Promise<void>((resolve: () => void): void => {
    server.listen(0, "127.0.0.1", resolve);
  });
  port = (server.address() as AddressInfo).port;

  /*
   * Both threads started before the first test: each compiles the
   * TypeScript it runs as it starts. Two requests at once start two.
   */
  await Promise.all(
    [1, 2].map(async (): Promise<void> => {
      await threaded.translate(
        { kind: CompatibleTranslationKind.PyroscopePush, encoding: "none" },
        pushOf([
          { labels: ALLOY_LABELS, profiles: [gzip(cpuProfile(SMALL, 0))] },
        ]),
      );
    }),
  );
  expect(threaded.threadCount).toBe(2);
  expect(threaded.isInline).toBe(false);
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void): void => {
    server.close((): void => {
      resolve();
    });
  });
  CompatibleTranslator.usePool(previousPool);
  await threaded.close();
  jest.restoreAllMocks();
});

beforeEach(() => {
  stored = new Map<string, Buffer>();
  jobs = [];
  queueBehaviour = "take";
  markUsed!.mockClear();
  (logger.debug as unknown as SpyInstance<typeof logger.debug>).mockClear();
});

/*
 * ---------------------------------------------------------------------------
 * The same answers and jobs, with threads and without
 * ---------------------------------------------------------------------------
 */

describe("a profile is answered and queued the same, translated in a thread or not", () => {
  test("a gzipped pprof /ingest, as pyroscope-nodejs and the pyroscope-rs SDKs post it", async () => {
    const outcome: Outcome = await both(
      upload(
        `name=${encodeURIComponent("checkout.cpu{env=prod}")}&${WINDOW}`,
        gzip(cpuProfile(SMALL, 1)),
      ),
    );

    expect(outcome.status).toBe(200);
    expect(outcome.jobs).toHaveLength(1);
    expect(outcome.jobs[0]).toMatchObject({
      type: "profiles",
      bodyFormat: "json",
      bodyEncoding: "zstd",
    });
  });

  test("a multipart /ingest of a pprof that is not gzipped, as pyroscope-go posts it", async () => {
    const form: { contentType: string; body: Buffer } = multipartOf(
      cpuProfile(SMALL, 2),
    );

    const outcome: Outcome = await both(
      upload(`name=checkout&${WINDOW}`, form.body, {
        "content-type": form.contentType,
      }),
    );

    expect(outcome.status).toBe(200);
    expect(outcome.jobs).toHaveLength(1);
  });

  test("a gzip-encoded /ingest, its window in milliseconds", async () => {
    const outcome: Outcome = await both(
      upload(
        `name=checkout&from=${FROM_SECONDS}000&until=${UNTIL_SECONDS}000`,
        gzip(cpuProfile(SMALL, 3)),
        { "content-encoding": "gzip" },
      ),
    );

    expect(outcome.status).toBe(200);
    expect(outcome.jobs).toHaveLength(1);
  });

  test("a pprof that names no time of its own, and no window: stamped now", async () => {
    const outcome: Outcome = await both(
      upload("name=checkout", gzip(cpuProfile(SMALL, 4, false))),
    );

    expect(outcome.status).toBe(200);
    expect(JSON.stringify(outcome.jobs[0]!["json"])).toContain('"<now>"');
  });

  test.each([
    ["named folded", "format=folded&"],
    ["not named, read as folded once it is no pprof", ""],
  ])("folded text, %s", async (_name: string, format: string) => {
    const outcome: Outcome = await both(
      upload(
        `${format}name=checkout&${WINDOW}`,
        Buffer.from("main;work;inner 12\nmain;idle 3\n"),
      ),
    );

    expect(outcome.status).toBe(200);
    expect(outcome.jobs).toHaveLength(1);
  });

  test("a push.v1 of two series, each sample gzipped or not, as Grafana Alloy pushes it: Connect's own answer", async () => {
    const outcome: Outcome = await both(
      connectPush(
        pushOf([
          {
            labels: ALLOY_LABELS,
            profiles: [gzip(cpuProfile(SMALL, 5)), cpuProfile(SMALL, 6)],
          },
          {
            labels: [
              ["__name__", "memory"],
              ["service_name", "billing"],
            ],
            profiles: [gzip(cpuProfile(SMALL, 7))],
          },
        ]),
      ),
    );

    // An empty push.v1.PushResponse, in the request's codec.
    expect(outcome.status).toBe(200);
    expect(outcome.contentType).toBe("application/proto");
    expect(outcome.body).toBe("");
    expect(outcome.jobs).toHaveLength(1);
    expect(
      (outcome.jobs[0]!["json"] as JSONObject)["resourceProfiles"],
    ).toHaveLength(3);
  });

  test("a gzip-encoded push.v1 that is no Connect request: the JSON answer", async () => {
    const outcome: Outcome = await both({
      path: "/pyroscope/push.v1.PusherService/Push",
      headers: {
        "content-type": "application/x-protobuf",
        "content-encoding": "gzip",
        ...BEARER,
      },
      body: gzip(
        pushOf([{ labels: ALLOY_LABELS, profiles: [cpuProfile(SMALL, 8)] }]),
      ),
    });

    expect(outcome.status).toBe(200);
    expect(outcome.contentType).toMatch(/^application\/json/);
    expect(outcome.jobs).toHaveLength(1);
  });

  test("a push of no profiles: answered, and nothing queued", async () => {
    const outcome: Outcome = await both(
      connectPush(pushOf([{ labels: ALLOY_LABELS, profiles: [] }])),
    );

    expect(outcome.status).toBe(200);
    expect(outcome.contentType).toBe("application/proto");
    expect(outcome.jobs).toEqual([]);
  });

  test.each<[string, () => ProfileRequest, number, string]>([
    [
      "an upload with no body",
      (): ProfileRequest => {
        return upload(`name=checkout&${WINDOW}`, Buffer.alloc(0));
      },
      400,
      "No profile data found in request body.",
    ],
    [
      "a push with no body",
      (): ProfileRequest => {
        return connectPush(Buffer.alloc(0));
      },
      400,
      "No push data found in request body.",
    ],
    [
      "an upload that says it is JFR",
      (): ProfileRequest => {
        return upload("name=checkout&format=jfr", gzip(cpuProfile(SMALL, 20)));
      },
      400,
      JFR_UNSUPPORTED_MESSAGE,
    ],
    [
      "JSON, which is no profile",
      (): ProfileRequest => {
        return upload(
          "name=checkout",
          Buffer.from(JSON.stringify({ profile: "nothing" })),
        );
      },
      400,
      NOT_A_PROFILE,
    ],
    [
      "a JFR recording sent without format=jfr",
      (): ProfileRequest => {
        return upload(
          "name=checkout",
          gzip(Buffer.from("FLR\u0000\u0002\u0000\u0001", "latin1")),
        );
      },
      400,
      JFR_UNSUPPORTED_MESSAGE,
    ],
    [
      "a profile that inflates past 32 MiB",
      (): ProfileRequest => {
        return upload("name=checkout&format=folded", bomb());
      },
      413,
      PYROSCOPE_TOO_LARGE_MESSAGE,
    ],
    [
      "a push whose sample inflates past 32 MiB",
      (): ProfileRequest => {
        return connectPush(
          pushOf([{ labels: ALLOY_LABELS, profiles: [bomb()] }]),
        );
      },
      413,
      PYROSCOPE_TOO_LARGE_MESSAGE,
    ],
  ])(
    "%s: refused in the endpoint's words",
    async (
      _name: string,
      request: () => ProfileRequest,
      status: number,
      message: string,
    ) => {
      const outcome: Outcome = await both(request());

      expect(outcome.status).toBe(status);
      expect(JSON.parse(outcome.body)).toEqual({ error: message });
      expect(outcome.jobs).toEqual([]);
    },
  );

  test.each<[string, () => ProfileRequest]>([
    [
      "a gzip stream that breaks off",
      (): ProfileRequest => {
        return upload(
          "name=checkout",
          Buffer.concat([
            Buffer.from([0x1f, 0x8b]),
            Buffer.from("this is not a gzip stream"),
          ] as Array<Uint8Array>),
        );
      },
    ],
    [
      "a push that is no protobuf",
      (): ProfileRequest => {
        return connectPush(Buffer.from([0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]));
      },
    ],
  ])(
    "%s: the error it always was, unexplained to the sender",
    async (_name: string, request: () => ProfileRequest) => {
      const outcome: Outcome = await both(request());

      // Its reference, the request's own, is not compared (withoutReference).
      expect(outcome.status).toBe(500);
      expect(JSON.parse(outcome.body)).toEqual({
        error: UNEXPLAINED_ERROR_MESSAGES.serverWithReference.replace(
          "{{reference}}",
          "<reference>",
        ),
        reference: "<reference>",
      });
      expect(outcome.jobs).toEqual([]);
    },
  );

  test("the pprof decode's own error is logged at debug, translated in a thread or not", async () => {
    const debugLines: () => Array<string> = (): Array<string> => {
      return (
        logger.debug as unknown as SpyInstance<typeof logger.debug>
      ).mock.calls.map((call: Array<unknown>): string => {
        return String(call[0]);
      });
    };

    const request: ProfileRequest = upload(
      "name=checkout",
      Buffer.from(JSON.stringify({ profile: "nothing" })),
    );

    for (const pool of [inline, threaded]) {
      (logger.debug as unknown as SpyInstance<typeof logger.debug>).mockClear();
      CompatibleTranslator.usePool(pool);

      try {
        expect((await send(request)).status).toBe(400);
      } finally {
        CompatibleTranslator.usePool(inline);
      }

      const lines: Array<string> = debugLines();
      const at: number = lines.indexOf(
        "Pyroscope ingest: pprof decode failed:",
      );

      expect(at).toBeGreaterThanOrEqual(0);
      // The decoder's own words, on the line after.
      expect(lines[at + 1]!.length).toBeGreaterThan(0);
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * The request thread
 * ---------------------------------------------------------------------------
 */

describe("with translation threads, the request thread decodes no profile", () => {
  test("an upload and a push are answered and queued, and the request thread never ran protobuf's decoder or the translation", async () => {
    const decodes: SpyInstance<typeof protobuf.Reader.create> = jest.spyOn(
      protobuf.Reader,
      "create",
    );
    const translations: SpyInstance<typeof CompatibleTranslation.translate> =
      jest.spyOn(CompatibleTranslation, "translate");

    CompatibleTranslator.usePool(threaded);

    try {
      const answers: Array<Answer> = [
        await send(
          upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(TYPICAL, 9))),
        ),
        await send(
          connectPush(
            pushOf([
              {
                labels: ALLOY_LABELS,
                profiles: [gzip(cpuProfile(TYPICAL, 10))],
              },
            ]),
          ),
        ),
      ];

      expect(
        answers.map((answer: Answer): number => {
          return answer.status;
        }),
      ).toEqual([200, 200]);
      expect(jobs).toHaveLength(2);
      expect(decodes).not.toHaveBeenCalled();
      expect(translations).not.toHaveBeenCalled();
    } finally {
      CompatibleTranslator.usePool(inline);
      decodes.mockRestore();
      translations.mockRestore();
    }
  });

  test("control: translated on the request thread, as before, protobuf's decoder is seen there", async () => {
    const decodes: SpyInstance<typeof protobuf.Reader.create> = jest.spyOn(
      protobuf.Reader,
      "create",
    );

    try {
      expect(
        (
          await send(
            upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(SMALL, 11))),
          )
        ).status,
      ).toBe(200);
      expect(decodes).toHaveBeenCalled();
    } finally {
      decodes.mockRestore();
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * What is stored, and counted
 * ---------------------------------------------------------------------------
 */

describe("a profile is stored at about the size it was sent, and counted at its JSON", () => {
  test("a busy service's CPU profile is stored smaller than the gzipped pprof its agent sent", async () => {
    const pprof: Buffer = cpuProfile(TYPICAL, 12);
    const sent: Buffer = gzip(pprof);

    CompatibleTranslator.usePool(threaded);

    try {
      expect((await send(upload(`name=checkout&${WINDOW}`, sent))).status).toBe(
        200,
      );
    } finally {
      CompatibleTranslator.usePool(inline);
    }

    expect(jobs).toHaveLength(1);

    const job: QueuedJob = jobs[0]!;
    const jsonBytes: number = Buffer.byteLength(job.json);

    /*
     * The OTLP JSON is many times what was sent; what Valkey holds is not:
     * less than the gzipped pprof, a fifth of the JSON at most.
     */
    expect(jsonBytes).toBeGreaterThan(sent.length * 5);
    expect(job.stored.length).toBeLessThan(sent.length);
    expect(job.stored.length * 5).toBeLessThan(jsonBytes);

    // Counted at the JSON, as the queue counted the object it was handed.
    expect(job.ingestBytes).toBe(jsonBytes);
    expect(job.decodeSizeHint).toBe(jsonBytes);
    expect(job.bodyEncoding).toBe("zstd");
  });

  test("a job keeps nothing of the request's headers but the service name", async () => {
    const outcome: Outcome = await both(
      upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(SMALL, 13)), {
        "x-oneuptime-service-name": "checkout",
      }),
    );

    expect(outcome.jobs[0]!["requestHeaders"]).toEqual({
      "x-oneuptime-service-name": "checkout",
    });
  });
});

/*
 * ---------------------------------------------------------------------------
 * When it cannot be taken
 * ---------------------------------------------------------------------------
 */

describe("a profile that cannot be taken now is answered 503, which every Pyroscope sender retries", () => {
  test("translation threads too far behind to take it: the full queue's answer, and the key is not marked used", async () => {
    const pool: CompatibleTranslationPool = new CompatibleTranslationPool({
      threads: 1,
      maxQueuedBytes: 1,
      workerPath: NEVER_READY_THREAD,
    });

    CompatibleTranslator.usePool(pool);

    try {
      // The first waits for a thread that never starts...
      const first: Promise<Answer> = send(
        upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(SMALL, 14))),
      );

      await until((): boolean => {
        return pool.queuedBytes > 0;
      }, "the first profile to wait for a thread");

      // ...so the queue of bodies waiting has no room for the next.
      for (const request of [
        upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(SMALL, 15))),
        connectPush(
          pushOf([{ labels: ALLOY_LABELS, profiles: [cpuProfile(SMALL, 16)] }]),
        ),
      ]) {
        const answer: Answer = await send(request);

        expect(answer.status).toBe(503);
        expect(JSON.parse(answer.body)).toEqual(QUEUE_UNAVAILABLE);
      }

      expect(jobs).toEqual([]);
      expect(markUsed).not.toHaveBeenCalled();

      // Closed, the pool translates what still waits on the request thread.
      await pool.close();

      expect((await first).status).toBe(200);
      expect(jobs).toHaveLength(1);
    } finally {
      CompatibleTranslator.usePool(inline);
      await pool.close();
    }
  });

  test("the queue cannot take it: 503, its reason kept from the sender, and the key is not marked used", async () => {
    const translate: SpyInstance<typeof CompatibleTranslator.translate> =
      jest.spyOn(CompatibleTranslator, "translate");

    queueBehaviour = "refuse";

    try {
      for (const pool of [inline, threaded]) {
        CompatibleTranslator.usePool(pool);

        for (const request of [
          upload(`name=checkout&${WINDOW}`, gzip(cpuProfile(SMALL, 17))),
          connectPush(
            pushOf([
              { labels: ALLOY_LABELS, profiles: [cpuProfile(SMALL, 18)] },
            ]),
          ),
        ]) {
          const answer: Answer = await send(request);

          expect(answer.status).toBe(503);
          expect(answer.contentType).toMatch(/^application\/json/);
          expect(JSON.parse(answer.body)).toEqual(QUEUE_UNAVAILABLE);
          expect(answer.body).not.toContain("the queue is full");
        }
      }

      expect(translate).toHaveBeenCalledTimes(4);
      expect(markUsed).not.toHaveBeenCalled();
    } finally {
      CompatibleTranslator.usePool(inline);
      translate.mockRestore();
    }
  });

  test("a translation refused for want of room is not translated on the request thread instead", async () => {
    const translate: SpyInstance<typeof CompatibleTranslator.translate> = jest
      .spyOn(CompatibleTranslator, "translate")
      .mockRejectedValue(new CompatibleQueueUnavailableError());
    const onRequestThread: SpyInstance<typeof CompatibleTranslation.translate> =
      jest.spyOn(CompatibleTranslation, "translate");

    try {
      const answer: Answer = await send(
        connectPush(
          pushOf([{ labels: ALLOY_LABELS, profiles: [cpuProfile(SMALL, 19)] }]),
        ),
      );

      expect(answer.status).toBe(503);
      expect(JSON.parse(answer.body)).toEqual(QUEUE_UNAVAILABLE);
      expect(onRequestThread).not.toHaveBeenCalled();
      expect(jobs).toEqual([]);
    } finally {
      translate.mockRestore();
      onRequestThread.mockRestore();
    }
  });
});
