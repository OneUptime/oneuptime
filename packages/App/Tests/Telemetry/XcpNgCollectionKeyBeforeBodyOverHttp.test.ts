/*
 * AN XCP-NG CONNECTION'S READ IS READ ONLY ONCE ITS PROBE'S KEY IS RIGHT,
 * AND TAKEN WHOLE (#11560), over HTTP, through StartServer's own middleware
 * - as every OneUptime service mounts it - and the real XCP-ng router,
 * mounted where the App mounts the probe routers, with real clients. Only
 * the probe's key lookup and what the router records the read as are
 * stubbed.
 *
 * The route was not among RequestBodyLimit's probe collections, so it fell
 * under "/probe/*": StartServer inflated, counted and parsed every read
 * before the route checked the probe's key, held to a large route's
 * 1,000,000 values. A client with a wrong key had the read inflated and
 * parsed before it was refused, and a large pool's read - up to 48 MiB of
 * metrics, millions of values - was refused 413, and lost. Now StartServer
 * leaves it to the route (readsBodyAfterAuthentication), which checks the
 * key first - from the headers, or from the report's opening for an older
 * probe - and reads the rest, up to a collection's 8,000,000 values, only
 * for a probe whose key is right.
 *
 * What each request cost is watched where it is spent: the bytes the server
 * read off the connection, the bytes zlib inflated, the JSON parsed, and -
 * when the key was checked - how much had been inflated and parsed by then.
 */
import XcpNgCollectionAPI from "../../FeatureSet/Telemetry/API/ProbeIngest/XcpNgCollection";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import ProbeService from "Common/Server/Services/ProbeService";
import XcpNgConnectionService from "Common/Server/Services/XcpNgConnectionService";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import {
  LARGE_REQUEST_BODY_JSON_VALUES,
  PROBE_INGEST_ROUTE_PREFIXES,
  REPORT_REQUEST_BODY_LIMIT,
  getRequestBodyLimit,
  readsBodyAfterAuthentication,
} from "Common/Server/Utils/RequestBodyLimit";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import { XcpNgCollectionReportOutcome } from "Common/Server/Utils/XcpNg/XcpNgProbeCollectionStore";
import {
  BodyServer,
  KIB,
  MIB,
  READ_OR_TWO,
  SentRequest,
  sendOverHttp,
  startBodyServer,
} from "Common/Tests/Server/TestingUtils/RequestBodyOverHttp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeKeyHeaders from "Common/Types/Probe/ProbeKeyHeaders";
import XcpNgConnectionType from "Common/Types/XcpNg/XcpNgConnectionType";
import { XcpNgCollectionReport } from "Common/Types/XcpNg/XcpNgProbeCollection";
import JsonElementCounter from "Common/Utils/JsonElementCount";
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
import crypto from "crypto";
import { Readable } from "stream";
import zlib from "zlib";

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): null => {
        return null;
      },
      isConnected: (): boolean => {
        return false;
      },
    },
  };
});

jest.setTimeout(300000);

// The probes the probe table holds: id -> key.
const PROBES: Record<string, string> = {
  "6c7f1e2a-3b4d-4e5f-8a9b-0c1d2e3f4a5b": "probe-one-key-3b9f1c7e5a2d48f6b0e9",
  "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f": "probe-two-key-8d2e4f6a1c3b5d7e9f0a",
};

const PROBE_ONE: string = Object.keys(PROBES)[0]!;
const PROBE_TWO: string = Object.keys(PROBES)[1]!;

const CONNECTION_ID: string = "11560000-0000-4000-8000-000000011560";
const POOL_ID: string = "b7569d99-30f8-178a-7d94-801de3e29b5b";

// Where the probe posts a read, under every prefix the probe routers are on.
const COLLECTION_PATHS: Array<string> = PROBE_INGEST_ROUTE_PREFIXES.map(
  (prefix: string): string => {
    return `${prefix}/probe/xcp-ng/collection`;
  },
);

const COLLECTION: string = COLLECTION_PATHS[0]!;

/*
 * What a client without the right key may cost before it is refused, as
 * RequestBodyOpening reads an opening: the 4 KiB opening, the zlib output
 * chunk that holds it and one more the inflate holds - and nothing counted
 * or parsed.
 */
const MOST_INFLATED_BEFORE_THE_KEY: number = 4 * KIB + 48 * KIB;

/*
 * A read as every probe release writes it: its key and id first
 * (ProbeAPIRequest.getDefaultRequestBody), then the report, with one OTLP
 * resource of the pool per `points` - seventeen JSON values each.
 * `noise` gives each resource an attribute no compressor can shrink, so a
 * read is as large on the wire as it is inflated.
 */
function read(data: {
  probeId: string;
  probeKey: string;
  points: number;
  status?: "Succeeded" | "Failed";
  noise?: boolean;
}): Buffer {
  const head: JSONObject = {
    probeKey: data.probeKey,
    probeId: data.probeId,
    probeCapabilities: ["networkDevicePing", "retryAllWorkWhenBusy"],
    probeVersion: "18.1.0",
    xcpNgConnectionId: CONNECTION_ID,
    settingsVersion: 3,
    collectedAt: "2026-11-29T12:00:00.000Z",
    status: data.status || "Succeeded",
    durationInMs: 900,
  };

  const parts: Array<string> = [];

  for (let index: number = 0; index < data.points; index++) {
    const attributes: Array<JSONObject> = [
      { key: "xcp_ng.pool.id", value: { stringValue: POOL_ID } },
    ];

    if (data.noise) {
      attributes.push({
        key: "noise",
        value: {
          stringValue: crypto
            .createHash("sha512")
            .update(`11560-${index}`)
            .digest("base64"),
        },
      });
    }

    parts.push(
      JSON.stringify({
        resource: { attributes: attributes },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "xcp_vm_cpu_usage",
                gauge: {
                  dataPoints: [
                    { asDouble: 0.25, timeUnixNano: "1795000000000000000" },
                  ],
                },
              },
            ],
          },
        ],
      }),
    );
  }

  return Buffer.from(
    `${JSON.stringify(head).slice(0, -1)},"resourceMetrics":[${parts.join(",")}]}`,
  );
}

// The headers a probe sends with a read, for a probe and a key.
function keyHeaders(probeId: string, probeKey: string): Record<string, string> {
  return ProbeKeyHeaders.build({ probeId: probeId, probeKey: probeKey });
}

// How many JSON values a read's JSON holds, as the limit counts them.
function valuesIn(json: Buffer): number {
  return JsonElementCounter.countBytes(json, {
    values: Number.POSITIVE_INFINITY,
    objectsArraysAndStrings: Number.POSITIVE_INFINITY,
  }).values;
}

// What the router recorded each read as: whose it was, and what it held.
const recorded: Array<{ probeId: string; resources: number; status: string }> =
  [];

// When each key check ran: what had been inflated and parsed by then.
const atKeyCheck: Array<{ inflated: number; parsed: number }> = [];

const watched: { inflated: number } = { inflated: 0 };

let jsonParse: ReturnType<typeof jest.spyOn>;
let watchers: Array<ReturnType<typeof jest.spyOn>> = [];
let server: BodyServer;

const readablePush: Readable["push"] = Readable.prototype.push;

// zlib's own functions are read-only: its output is counted on its streams.
const ZLIB_STREAMS: Array<{ push: Readable["push"] }> = [
  (zlib as unknown as { Gunzip: { prototype: { push: Readable["push"] } } })
    .Gunzip.prototype,
  (zlib as unknown as { Inflate: { prototype: { push: Readable["push"] } } })
    .Inflate.prototype,
];

// The longest text JSON.parse has been handed since the test began.
function longestJsonParsed(): number {
  return (jsonParse.mock.calls as Array<Array<unknown>>).reduce(
    (longest: number, call: Array<unknown>): number => {
      return typeof call[0] === "string"
        ? Math.max(longest, call[0].length)
        : longest;
    },
    0,
  );
}

// A large read of probe one: more values than a large route takes.
let largeJson: Buffer;
let largeRead: Buffer;

// A read of probe one as large on the wire as it is inflated.
let noisyRead: Buffer;

beforeAll(async () => {
  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  // Nothing is ingested: what is read, and whose it is, is all that is asked.
  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(true);

  // The probe table, as the key check reads it.
  jest
    .spyOn(ProbeService, "verifyProbeKey")
    .mockImplementation(
      async (data: {
        probeId: ObjectID;
        probeKey: string;
      }): Promise<boolean> => {
        atKeyCheck.push({
          inflated: watched.inflated,
          parsed: longestJsonParsed(),
        });

        return PROBES[data.probeId.toString()] === data.probeKey;
      },
    );
  jest
    .spyOn(ProbeService, "hasProbeWithId")
    .mockImplementation(async (probeId: ObjectID): Promise<boolean> => {
      return Boolean(PROBES[probeId.toString()]);
    });
  jest
    .spyOn(ProbeService, "updateLastAlive")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(XcpNgConnectionService, "recordCollectionReport")
    .mockImplementation(
      async (data: {
        probeId: ObjectID;
        report: XcpNgCollectionReport;
      }): Promise<XcpNgCollectionReportOutcome> => {
        recorded.push({
          probeId: data.probeId.toString(),
          resources: Array.isArray(data.report.resourceMetrics)
            ? data.report.resourceMetrics.length
            : 0,
          status: data.report.status,
        });

        return {
          accepted: true,
          projectId: new ObjectID("11560000-0000-4000-8000-0000000000aa"),
          connectionName: "Production Xen Orchestra",
          connectionType: XcpNgConnectionType.XenOrchestra,
          isCurrent: true,
        };
      },
    );

  largeJson = read({
    probeId: PROBE_ONE,
    probeKey: PROBES[PROBE_ONE]!,
    points: 110000,
  });
  largeRead = zlib.gzipSync(largeJson);
  noisyRead = zlib.gzipSync(
    read({
      probeId: PROBE_ONE,
      probeKey: PROBES[PROBE_ONE]!,
      points: 160000,
      noise: true,
    }),
  );

  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();

  // As the App mounts the probe routers (PROBE_INGEST_PREFIXES).
  app.use(
    PROBE_INGEST_ROUTE_PREFIXES.map((prefix: string): string => {
      return prefix || "/";
    }),
    XcpNgCollectionAPI,
  );
  app.use(expressErrorHandler);

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
  jest.restoreAllMocks();
});

beforeEach(() => {
  recorded.length = 0;
  atKeyCheck.length = 0;
  watched.inflated = 0;
  (ProbeService.verifyProbeKey as unknown as jest.Mock).mockClear();

  jsonParse = jest.spyOn(JSON, "parse");

  watchers = ZLIB_STREAMS.map(
    (prototype: { push: Readable["push"] }): ReturnType<typeof jest.spyOn> => {
      return jest.spyOn(prototype, "push").mockImplementation(function (
        this: Readable,
        chunk: unknown,
        encoding?: Parameters<Readable["push"]>[1],
      ): boolean {
        if (Buffer.isBuffer(chunk)) {
          watched.inflated += chunk.length;
        }

        return readablePush.call(this, chunk, encoding);
      });
    },
  );
});

afterEach(() => {
  for (const watcher of watchers) {
    watcher.mockRestore();
  }

  watchers = [];
  jsonParse.mockRestore();
});

function post(data: {
  path?: string;
  body: Buffer;
  headers?: Record<string, string>;
}): Promise<SentRequest> {
  return sendOverHttp(server, {
    path: data.path || COLLECTION,
    headers: {
      "content-type": "application/json",
      "content-encoding": "gzip",
      ...(data.headers || {}),
    },
    body: data.body,
  });
}

function answerOf(sent: SentRequest): JSONObject {
  return (sent.answer.json as JSONObject) || {};
}

describe("the route StartServer leaves an XCP-ng read to", () => {
  test("is the collection, under every prefix: read after the key, held to a collection's 8,000,000 values", () => {
    for (const routePath of COLLECTION_PATHS) {
      expect({
        routePath,
        afterAuthentication: readsBodyAfterAuthentication(routePath),
        limit: getRequestBodyLimit(routePath),
      }).toEqual({
        routePath,
        afterAuthentication: true,
        limit: REPORT_REQUEST_BODY_LIMIT,
      });
    }
  });

  test("the reads below are what the issue names: more values than a large route takes, fewer than a collection's limit", () => {
    const values: number = valuesIn(largeJson);

    expect(values).toBeGreaterThan(LARGE_REQUEST_BODY_JSON_VALUES);
    expect(values).toBeLessThan(REPORT_REQUEST_BODY_LIMIT.values);
    // Megabytes on the wire too: far more than a socket read or two.
    expect(noisyRead.length).toBeGreaterThan(8 * MIB);
  });
});

describe("a probe that sends its key in the headers", () => {
  test("with a wrong key, is refused before a byte of the read is inflated or parsed: the key's refusal, not the body's", async () => {
    const sent: SentRequest = await post({
      body: largeRead,
      headers: keyHeaders(PROBE_ONE, "a-wrong-key"),
    });

    expect(sent.answer.status).toBe(400);
    expect(answerOf(sent)["message"]).toBe(
      ProbeConnectionRefusals.wrongIdOrKey,
    );

    // The key was checked once, with nothing of the read inflated or parsed.
    expect(atKeyCheck).toHaveLength(1);
    expect(atKeyCheck[0]!.inflated).toBe(0);
    expect(atKeyCheck[0]!.parsed).toBeLessThan(KIB);
    expect(watched.inflated).toBe(0);
    expect(longestJsonParsed()).toBeLessThan(KIB);
    expect(recorded).toEqual([]);
  });

  test("with a wrong key, has no more than a socket read or two read off its connection, of a read sent 8 MiB long or more", async () => {
    const sent: SentRequest = await post({
      body: noisyRead,
      headers: keyHeaders(PROBE_ONE, "a-wrong-key"),
    });

    expect(sent.answer.status).toBe(400);
    expect(answerOf(sent)["message"]).toBe(
      ProbeConnectionRefusals.wrongIdOrKey,
    );
    expect(await server.readInAll(sent.tag)).toBeLessThanOrEqual(READ_OR_TWO);
    expect(watched.inflated).toBe(0);
    expect(recorded).toEqual([]);
  });

  test("with the right key, has a read of more than a large route's 1,000,000 values taken whole, under every prefix", async () => {
    const inflatedBytes: number = largeJson.length;

    for (const routePath of COLLECTION_PATHS) {
      recorded.length = 0;
      atKeyCheck.length = 0;
      watched.inflated = 0;
      // What the read of the prefix before was parsed as is not this one's.
      jsonParse.mockClear();

      const sent: SentRequest = await post({
        path: routePath,
        body: largeRead,
        headers: keyHeaders(PROBE_ONE, PROBES[PROBE_ONE]!),
      });

      expect({ routePath, status: sent.answer.status }).toEqual({
        routePath,
        status: 200,
      });
      expect(answerOf(sent)).toMatchObject({ accepted: true });
      expect(recorded).toEqual([
        { probeId: PROBE_ONE, resources: 110000, status: "Succeeded" },
      ]);

      // Checked from the headers, before a byte was inflated; then read whole.
      expect(atKeyCheck).toHaveLength(1);
      expect(atKeyCheck[0]!.inflated).toBe(0);
      expect(atKeyCheck[0]!.parsed).toBeLessThan(KIB);
      expect(watched.inflated).toBe(inflatedBytes);
    }
  });

  test("with the right key and a read sent as it is, the same", async () => {
    const sent: SentRequest = await sendOverHttp(server, {
      path: COLLECTION,
      headers: {
        "content-type": "application/json",
        ...keyHeaders(PROBE_TWO, PROBES[PROBE_TWO]!),
      },
      body: read({
        probeId: PROBE_TWO,
        probeKey: PROBES[PROBE_TWO]!,
        points: 110000,
      }),
    });

    expect(sent.answer.status).toBe(200);
    expect(recorded).toEqual([
      { probeId: PROBE_TWO, resources: 110000, status: "Succeeded" },
    ]);
  });

  test("is the headers' probe, whatever probe the read names", async () => {
    const sent: SentRequest = await post({
      body: zlib.gzipSync(
        read({ probeId: PROBE_TWO, probeKey: PROBES[PROBE_TWO]!, points: 3 }),
      ),
      headers: keyHeaders(PROBE_ONE, PROBES[PROBE_ONE]!),
    });

    expect(sent.answer.status).toBe(200);
    expect(recorded).toEqual([
      { probeId: PROBE_ONE, resources: 3, status: "Succeeded" },
    ]);
  });
});

describe("an older probe, whose key is in its read alone", () => {
  test("has its key checked from the read's opening, before the rest is inflated, and a read of more than 1,000,000 values taken whole", async () => {
    const sent: SentRequest = await post({ body: largeRead });

    expect(sent.answer.status).toBe(200);
    expect(recorded).toEqual([
      { probeId: PROBE_ONE, resources: 110000, status: "Succeeded" },
    ]);

    expect(atKeyCheck).toHaveLength(1);
    expect(atKeyCheck[0]!.inflated).toBeLessThanOrEqual(
      MOST_INFLATED_BEFORE_THE_KEY,
    );
    expect(atKeyCheck[0]!.parsed).toBeLessThan(KIB);
    expect(watched.inflated).toBe(largeJson.length);
  });

  test("is refused when that key is wrong, the read never inflated past its opening nor parsed", async () => {
    const sent: SentRequest = await post({
      body: zlib.gzipSync(
        read({ probeId: PROBE_ONE, probeKey: "an-old-key", points: 110000 }),
      ),
    });

    expect(sent.answer.status).toBe(400);
    expect(answerOf(sent)["message"]).toBe(
      ProbeConnectionRefusals.wrongIdOrKey,
    );
    expect(watched.inflated).toBeLessThanOrEqual(MOST_INFLATED_BEFORE_THE_KEY);
    expect(longestJsonParsed()).toBeLessThan(KIB);
    expect(recorded).toEqual([]);
  });

  test("a failed read, shorter than an opening, is its own opening", async () => {
    const body: string = JSON.stringify({
      probeKey: PROBES[PROBE_TWO],
      probeId: PROBE_TWO,
      xcpNgConnectionId: CONNECTION_ID,
      settingsVersion: 3,
      collectedAt: "2026-11-29T12:00:00.000Z",
      status: "Failed",
      errorCode: "ConnectionTimedOut",
      errorMessage: "Xen Orchestra at xo.example.com:443 did not answer.",
      durationInMs: 30000,
    });

    expect(body.length).toBeLessThan(4 * KIB);

    const sent: SentRequest = await post({
      body: zlib.gzipSync(Buffer.from(body)),
    });

    expect(sent.answer.status).toBe(200);
    expect(recorded).toEqual([
      { probeId: PROBE_TWO, resources: 0, status: "Failed" },
    ]);
  });
});

describe("a client without the right key", () => {
  test("that sends none, is refused at the read's opening: nothing parsed, nothing recorded", async () => {
    const sent: SentRequest = await post({
      body: zlib.gzipSync(Buffer.from(`[${"{},".repeat(1500000)}{}]`)),
    });

    expect(sent.answer.status).toBe(400);
    expect(answerOf(sent)["message"]).toBe(
      ProbeConnectionRefusals.missingIdOrKey,
    );
    expect(watched.inflated).toBeLessThanOrEqual(MOST_INFLATED_BEFORE_THE_KEY);
    expect(longestJsonParsed()).toBeLessThan(KIB);
    expect(recorded).toEqual([]);
  });
});
