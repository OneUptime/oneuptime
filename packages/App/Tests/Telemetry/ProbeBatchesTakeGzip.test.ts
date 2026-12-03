import {
  PROBE_BATCH_NOT_JSON_MESSAGE,
  readProbeBatchBody,
} from "../../FeatureSet/Telemetry/Middleware/ProbeBatchBody";
import ProbeAuthorization from "../../FeatureSet/Telemetry/Middleware/ProbeAuthorization";
import { ProbeExpressRequest } from "../../FeatureSet/Telemetry/Types/Request";
import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import AppBodyParsers from "Common/Server/Middleware/AppBodyParsers";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import getRequestBodyLimit from "Common/Server/Utils/RequestBodyLimit";
import { JSONObject } from "Common/Types/JSON";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import type { SpyInstance } from "jest-mock";
import path from "path";
import { PassThrough } from "stream";
import zlib from "zlib";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

/*
 * A PROBE'S BATCHES, GZIP-COMPRESSED OR NOT (#12304).
 *
 * A probe sends its check results, device polls, syslog, flows and SNMP
 * traps (#12315) gzip-compressed once a batch's JSON reaches 8 KB.
 * StartServer inflates a gzip body - held to the route's limit, its values
 * counted - and hands it on as its bytes: each of these routes reads them
 * as JSON
 * (readProbeBatchBody) before the probe's key is read from them. Here:
 * each route runs it, before the key check; and through StartServer's own
 * reader (AppBodyParsers.read, at the route's limit) a batch reaches the
 * key check the same object, compressed or not.
 */

const APP: string = path.resolve(__dirname, "..", "..");

const BATCH_ROUTES: Array<{ file: string; route: string }> = [
  {
    file: "FeatureSet/Telemetry/API/ProbeIngest/Probe.ts",
    route: "/probe/response/ingest-batch",
  },
  {
    file: "FeatureSet/Telemetry/API/ProbeIngest/NetworkDevicePoll.ts",
    route: "/probe/network-device/response/ingest-batch",
  },
  {
    file: "FeatureSet/Telemetry/API/ProbeIngest/Syslog.ts",
    route: "/probe/syslog",
  },
  {
    file: "FeatureSet/Telemetry/API/ProbeIngest/NetworkFlow.ts",
    route: "/probe/network-flow",
  },
  {
    file: "FeatureSet/Telemetry/API/ProbeIngest/Probe.ts",
    route: "/probe/snmp-trap/batch",
  },
];

// A batch as a probe sends one: its key and id first.
const BATCH: JSONObject = {
  probeKey: "probe-key",
  probeId: "11111111-2222-4333-8444-555555555555",
  probeCapabilities: ["retryWhenBusy"],
  probeMonitorResponses: Array.from(
    { length: 40 },
    (_unused: unknown, index: number): JSONObject => {
      return {
        monitorId: { _type: "ObjectID", value: `monitor-${index}` },
        isOnline: index % 5 !== 0,
        responseBody: `<html><body>${"page ".repeat(60)}${index}</body></html>`,
        responseHeaders: { "content-type": "text/html", etag: `"${index}"` },
      };
    },
  ),
};

function requestOf(data: {
  path: string;
  body: Buffer;
  headers: Record<string, string>;
}): ExpressRequest {
  const stream: PassThrough = new PassThrough();
  const req: ExpressRequest = stream as unknown as ExpressRequest;

  Object.assign(req, {
    method: "POST",
    url: data.path,
    path: data.path,
    headers: {
      ...data.headers,
      "content-length": String(data.body.length),
    },
  });

  setImmediate(() => {
    stream.end(data.body);
  });

  return req;
}

interface Answered {
  status?: number;
  body?: unknown;
}

function answeringResponse(
  answered: Answered,
  done: () => void,
): ExpressResponse {
  const res: Record<string, unknown> = {
    headersSent: false,
    shouldKeepAlive: true,
    setHeader: (): void => {},
    status: (status: number): unknown => {
      answered.status = status;
      return res;
    },
    send: (body: unknown): unknown => {
      answered.body = body;
      done();
      return res;
    },
  };

  return res as unknown as ExpressResponse;
}

// The request through StartServer's reader at the route's limit, then readProbeBatchBody.
function readAsTheRouteDoes(req: ExpressRequest): Promise<{
  error?: unknown;
  answered: Answered;
}> {
  const answered: Answered = {};

  return new Promise(
    (resolve: (value: { error?: unknown; answered: Answered }) => void) => {
      const res: ExpressResponse = answeringResponse(answered, () => {
        resolve({ answered });
      });

      AppBodyParsers.read(
        req,
        res,
        ((readError?: unknown): void => {
          if (readError) {
            resolve({ error: readError, answered });
            return;
          }

          readProbeBatchBody(req as ProbeExpressRequest, res, ((
            error?: unknown,
          ): void => {
            resolve({ error, answered });
          }) as NextFunction);
        }) as NextFunction,
        getRequestBodyLimit(req.path),
      );
    },
  );
}

describe("each probe batch route reads a gzip-compressed batch as JSON before the probe's key is read from it", () => {
  for (const { file, route } of BATCH_ROUTES) {
    test(`${route} runs readProbeBatchBody, then the key check`, () => {
      const source: string = fs
        .readFileSync(path.join(APP, file), "utf8")
        .replace(/\s+/g, " ");
      const start: number = source.indexOf(`router.post( "${route}",`);

      expect(start).toBeGreaterThanOrEqual(0);

      // The route's middlewares: what comes before its handler.
      const chain: string = source.slice(
        start,
        source.indexOf("async (", start),
      );
      const reads: number = chain.indexOf("readProbeBatchBody");
      const checksKey: number = chain.indexOf(
        "ProbeAuthorization.isAuthorizedServiceMiddleware",
      );

      expect({ route, reads: reads >= 0, checksKey: checksKey >= 0 }).toEqual({
        route,
        reads: true,
        checksKey: true,
      });
      expect(reads).toBeLessThan(checksKey);
    });
  }
});

describe("through StartServer's reader, a batch reaches the key check the same object, gzip-compressed or not", () => {
  const text: Buffer = Buffer.from(JSON.stringify(BATCH));

  for (const { route } of BATCH_ROUTES) {
    const routePath: string = `/probe-ingest${route}`;

    test(`${route}: gzip-compressed`, async () => {
      const req: ExpressRequest = requestOf({
        path: routePath,
        body: zlib.gzipSync(text),
        headers: {
          "content-type": "application/json",
          "content-encoding": "gzip",
        },
      });

      const read: { error?: unknown; answered: Answered } =
        await readAsTheRouteDoes(req);

      expect(read).toEqual({ error: undefined, answered: {} });
      expect((req as unknown as { body: unknown }).body).toEqual(BATCH);
    });

    test(`${route}: as every probe sent it before`, async () => {
      const req: ExpressRequest = requestOf({
        path: routePath,
        body: text,
        headers: { "content-type": "application/json" },
      });

      const read: { error?: unknown; answered: Answered } =
        await readAsTheRouteDoes(req);

      expect(read).toEqual({ error: undefined, answered: {} });
      expect((req as unknown as { body: unknown }).body).toEqual(BATCH);
    });
  }

  test("before this, the key check read a compressed batch as a body without a key and answered 400: what the probe reads as a OneUptime older than itself", async () => {
    const req: ExpressRequest = requestOf({
      path: "/probe-ingest/probe/response/ingest-batch",
      body: zlib.gzipSync(text),
      headers: {
        "content-type": "application/json",
        "content-encoding": "gzip",
      },
    });
    const answered: Answered = {};

    await new Promise<void>((resolve: () => void) => {
      const res: ExpressResponse = answeringResponse(answered, resolve);

      AppBodyParsers.read(
        req,
        res,
        ((): void => {
          // As the route ran before: straight to the key check, the body its bytes.
          void ProbeAuthorization.isAuthorizedServiceMiddleware(
            req as ProbeExpressRequest,
            res,
            (() => {
              resolve();
            }) as NextFunction,
          );
        }) as NextFunction,
        getRequestBodyLimit(req.path),
      );
    });

    expect(answered).toEqual({
      status: 400,
      body: { message: ProbeConnectionRefusals.missingIdOrKey },
    });
  });

  test("a compressed batch that is not JSON is refused 400, saying so", async () => {
    const req: ExpressRequest = requestOf({
      path: "/probe-ingest/probe/response/ingest-batch",
      body: zlib.gzipSync(Buffer.from("probeKey=probe-key")),
      headers: {
        "content-type": "application/octet-stream",
        "content-encoding": "gzip",
      },
    });

    const read: { error?: unknown; answered: Answered } =
      await readAsTheRouteDoes(req);

    expect(read.answered).toEqual({
      status: 400,
      body: { message: PROBE_BATCH_NOT_JSON_MESSAGE },
    });
  });

  test("a compressed batch of more values than the route takes is refused 413 before JSON.parse sees it", async () => {
    const values: number = getRequestBodyLimit(
      "/probe-ingest/probe/response/ingest-batch",
    ).values;
    const bomb: Buffer = Buffer.from(
      `{"probeKey":"k","probeId":"i","x":[${"0,".repeat(values)}0]}`,
    );
    const req: ExpressRequest = requestOf({
      path: "/probe-ingest/probe/response/ingest-batch",
      body: zlib.gzipSync(bomb),
      // Not JSON's type: not counted as it inflates, so counted here.
      headers: {
        "content-type": "text/plain",
        "content-encoding": "gzip",
      },
    });
    const jsonParse: SpyInstance<typeof JSON.parse> = jest.spyOn(JSON, "parse");

    try {
      const read: { error?: unknown; answered: Answered } =
        await readAsTheRouteDoes(req);

      expect(read.error).toMatchObject({
        type: "entity.too.many.values",
        status: 413,
      });
      expect(jsonParse).not.toHaveBeenCalled();
    } finally {
      jsonParse.mockRestore();
    }
  }, 60_000);
});
