import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";
import zlib from "zlib";
import OpenAPI, {
  OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS,
  OPENAPI_SPEC_CSV_REFUSAL,
} from "../../../Server/API/OpenAPI";
import LocalCache from "../../../Server/Infrastructure/LocalCache";
import JsonToCsv from "../../../Server/Utils/JsonToCsv";
import OpenAPIUtil, {
  OpenAPISpecResponse,
} from "../../../Server/Utils/OpenAPI";
import {
  OpenAPISpecBuildError,
  OpenAPISpecBusyError,
} from "../../../Server/Utils/OpenAPISpecThread";
import { JSONObject } from "../../../Types/JSON";

/*
 * GET /api/openapi/spec serves the spec the App built in a thread of its
 * own and keeps gzipped (OpenAPIUtil.getOpenAPISpecResponse): about 1 MB,
 * where the document kept as objects was 33 MB of the App's heap. These
 * hold the route to serving what it served before - the same JSON, as JSON,
 * with an ETag a client can send back - now gzipped to every client that
 * accepts gzip.
 *
 * The spec here is a small stand-in; the App's
 * Tests/Utils/OpenAPISpecResponse.test.ts builds the real one.
 */

/*
 * Express hands a route's next(err) on with `setImmediate`, which Common's
 * jest environment (jsdom) does not expose: lend it the real one from Node,
 * as MultipartFormData.test.ts does.
 */
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

const DOCUMENT: JSONObject = {
  openapi: "3.0.0",
  info: {
    title: "OneUptime OpenAPI Specification",
    version: "1.0.0",
    // Past Latin-1, as the real spec's descriptions are.
    description: "Monitors \u{2014} and incidents.",
  },
  paths: { "/monitor/get-list": { post: { summary: "List monitors" } } },
};
const JSON_TEXT: string = JSON.stringify(DOCUMENT);
const SPEC: OpenAPISpecResponse = {
  gzip: zlib.gzipSync(Buffer.from(JSON_TEXT, "utf8")),
  etag: 'W/"8a-abcdefghijklmnopqrstuvwxyz0"',
  bytes: Buffer.byteLength(JSON_TEXT, "utf8"),
};

interface RawResult {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

let server: http.Server;
let baseUrl: string = "";

interface SpecRequest {
  method?: string;
  headers?: Record<string, string>;
}

function request(requestPath: string, init?: SpecRequest): Promise<RawResult> {
  return requestUrl(`${baseUrl}${requestPath}`, init);
}

function requestUrl(url: string, init?: SpecRequest): Promise<RawResult> {
  return new Promise<RawResult>(
    (resolve: (result: RawResult) => void, reject: (error: Error) => void) => {
      const clientRequest: http.ClientRequest = http.request(
        url,
        { method: init?.method || "GET", headers: init?.headers || {} },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];
          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              headers: response.headers,
              body: Buffer.concat(chunks),
            });
          });
          response.on("error", reject);
        },
      );
      clientRequest.on("error", reject);
      clientRequest.end();
    },
  );
}

const SCOPED_DOCUMENT: JSONObject = {
  openapi: "3.0.0",
  info: {
    title: "OneUptime OpenAPI Specification (incidents)",
    version: "1.0.0",
    description: "Scoped spec for incidents.",
  },
  paths: { "/incident/get-list": { post: { summary: "List incidents" } } },
};
const SCOPED_JSON_TEXT: string = JSON.stringify(SCOPED_DOCUMENT);
const SCOPED_SPEC: OpenAPISpecResponse = {
  gzip: zlib.gzipSync(Buffer.from(SCOPED_JSON_TEXT, "utf8")),
  etag: 'W/"6b-scoped000000000000000000000"',
  bytes: Buffer.byteLength(SCOPED_JSON_TEXT, "utf8"),
};

beforeAll(async () => {
  jest.spyOn(OpenAPIUtil, "getOpenAPISpecResponse").mockResolvedValue(SPEC);
  jest
    .spyOn(OpenAPIUtil, "getScopedOpenAPISpecResponse")
    .mockResolvedValue(SCOPED_SPEC);
  const buildSpy: unknown = jest.spyOn(OpenAPIUtil, "buildOpenAPISpec");
  expect(buildSpy).toBeDefined();

  const app: express.Express = express();
  app.use("/api", OpenAPI.getRouter());
  // The same route behind a middleware that varies the response by Origin.
  app.use(
    "/varied",
    (
      _req: express.Request,
      res: express.Response,
      next: express.NextFunction,
    ) => {
      res.vary("Origin");
      next();
    },
    OpenAPI.getRouter(),
  );
  server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  jest.restoreAllMocks();
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

describe("GET /api/openapi/spec", () => {
  test("sends the kept gzip as it is to a client that accepts gzip", async () => {
    const result: RawResult = await request("/api/openapi/spec", {
      headers: { "accept-encoding": "gzip, deflate, br" },
    });

    expect(result.status).toBe(200);
    expect(result.headers["content-encoding"]).toBe("gzip");
    expect(result.headers["content-type"]).toBe(
      "application/json; charset=utf-8",
    );
    expect(String(result.headers["vary"])).toContain("Accept-Encoding");
    expect(result.headers["etag"]).toBe(SPEC.etag);
    expect(result.headers["content-length"]).toBe(String(SPEC.gzip.length));
    expect(result.body.equals(SPEC.gzip)).toBe(true);
    expect(JSON.parse(zlib.gunzipSync(result.body).toString("utf8"))).toEqual(
      DOCUMENT,
    );
  });

  test.each([
    ["no Accept-Encoding", {}],
    ["Accept-Encoding without gzip", { "accept-encoding": "br, deflate" }],
    ["gzip refused (q=0)", { "accept-encoding": "gzip;q=0, identity" }],
  ])(
    "sends the JSON itself to a client with %s",
    async (_name: string, headers: Record<string, string>) => {
      const result: RawResult = await request("/api/openapi/spec", {
        headers: headers,
      });

      expect(result.status).toBe(200);
      expect(result.headers["content-encoding"]).toBeUndefined();
      expect(result.headers["content-type"]).toBe(
        "application/json; charset=utf-8",
      );
      expect(result.headers["etag"]).toBe(SPEC.etag);
      expect(result.headers["content-length"]).toBe(String(SPEC.bytes));
      expect(result.body.toString("utf8")).toBe(JSON_TEXT);
    },
  );

  test("answers 304 to a client that has it (If-None-Match), with no body", async () => {
    const result: RawResult = await request("/api/openapi/spec", {
      headers: { "if-none-match": SPEC.etag, "accept-encoding": "gzip" },
    });

    expect(result.status).toBe(304);
    expect(result.headers["etag"]).toBe(SPEC.etag);
    expect(String(result.headers["vary"])).toContain("Accept-Encoding");
    expect(result.body.length).toBe(0);
    // As res.send answered a 304: no body, so nothing that describes one.
    expect(result.headers["content-type"]).toBeUndefined();
    expect(result.headers["content-encoding"]).toBeUndefined();
    expect(result.headers["content-length"]).toBeUndefined();
  });

  test("answers 304 as res.send answered it before: the same status and headers", async () => {
    // The route as it was: the document through Express's res.send.
    const before: express.Express = express();
    before.get(
      "/api/openapi/spec",
      (_req: express.Request, res: express.Response) => {
        res.send(DOCUMENT);
      },
    );
    const beforeServer: http.Server = http.createServer(before);
    await new Promise<void>((resolve: () => void) => {
      beforeServer.listen(0, "127.0.0.1", resolve);
    });
    const beforePort: number = (beforeServer.address() as AddressInfo).port;

    try {
      const beforeEtag: string = before.get("etag fn")(JSON_TEXT, "utf8");
      const was: RawResult = await requestUrl(
        `http://127.0.0.1:${beforePort}/api/openapi/spec`,
        { headers: { "if-none-match": beforeEtag } },
      );
      const now: RawResult = await request("/api/openapi/spec", {
        headers: { "if-none-match": SPEC.etag },
      });

      expect(was.status).toBe(304);
      expect(now.status).toBe(was.status);
      for (const header of [
        "content-type",
        "content-length",
        "content-encoding",
        "transfer-encoding",
      ]) {
        expect({ header, now: now.headers[header] }).toEqual({
          header,
          now: was.headers[header],
        });
      }
      expect(now.body.length).toBe(was.body.length);
    } finally {
      await new Promise<void>((resolve: () => void) => {
        beforeServer.close(() => {
          resolve();
        });
      });
    }
  });

  test("adds Accept-Encoding to what a middleware already varies the response by", async () => {
    const result: RawResult = await request("/varied/openapi/spec", {
      headers: { "accept-encoding": "gzip" },
    });

    expect(result.status).toBe(200);
    expect(result.headers["content-encoding"]).toBe("gzip");
    expect(
      String(result.headers["vary"])
        .split(",")
        .map((field: string): string => {
          return field.trim();
        }),
    ).toEqual(["Origin", "Accept-Encoding"]);
  });

  test("sends it again to a client with another ETag", async () => {
    const result: RawResult = await request("/api/openapi/spec", {
      headers: { "if-none-match": 'W/"1-other"' },
    });

    expect(result.status).toBe(200);
    expect(result.body.toString("utf8")).toBe(JSON_TEXT);
  });

  test("answers HEAD with the headers alone", async () => {
    const result: RawResult = await request("/api/openapi/spec", {
      method: "HEAD",
      headers: { "accept-encoding": "gzip" },
    });

    expect(result.status).toBe(200);
    expect(result.headers["content-encoding"]).toBe("gzip");
    expect(result.headers["content-length"]).toBe(String(SPEC.gzip.length));
    expect(result.body.length).toBe(0);
  });

  /*
   * The spec is JSON only (#12496). ?output-type=csv, which list requests
   * take, made the route parse the whole spec and convert it to CSV on the
   * event loop at every request, for anyone: 400 to 800 ms of it for the
   * real 24 MB spec, for a CSV no spreadsheet could read (its cells were
   * the JSON of the spec's top-level keys, 18 MB for "components").
   */
  describe("?output-type=csv", () => {
    test.each([
      ["the whole spec", "/api/openapi/spec?output-type=csv"],
      [
        "a scoped spec",
        "/api/openapi/spec?group=incidents,monitors&output-type=csv",
      ],
      [
        "a spec of an unknown group",
        "/api/openapi/spec?output-type=csv&group=does-not-exist",
      ],
    ])(
      "for %s, is refused with a 400 that says the spec is JSON only, before anything is built or converted",
      async (_case: string, requestPath: string) => {
        const whole: number = jest.mocked(OpenAPIUtil.getOpenAPISpecResponse)
          .mock.calls.length;
        const scoped: number = jest.mocked(
          OpenAPIUtil.getScopedOpenAPISpecResponse,
        ).mock.calls.length;
        const toCsv: ReturnType<typeof jest.spyOn> = jest.spyOn(
          JsonToCsv,
          "ToCsv",
        );

        try {
          const result: RawResult = await request(requestPath, {
            headers: { "accept-encoding": "gzip" },
          });

          expect(result.status).toBe(400);
          expect(result.headers["content-encoding"]).toBeUndefined();
          expect(
            (
              JSON.parse(result.body.toString("utf8")) as Record<
                string,
                unknown
              >
            )["message"],
          ).toBe(OPENAPI_SPEC_CSV_REFUSAL);

          expect(
            jest.mocked(OpenAPIUtil.getOpenAPISpecResponse).mock.calls.length,
          ).toBe(whole);
          expect(
            jest.mocked(OpenAPIUtil.getScopedOpenAPISpecResponse).mock.calls
              .length,
          ).toBe(scoped);
          expect(toCsv).not.toHaveBeenCalled();
        } finally {
          toCsv.mockRestore();
        }
      },
    );

    test("says how to get the spec instead", () => {
      expect(OPENAPI_SPEC_CSV_REFUSAL).toBe(
        "The OpenAPI specification is served as JSON only. Ask for it without ?output-type=csv.",
      );
    });

    test("is refused to HEAD too, with no body", async () => {
      const result: RawResult = await request(
        "/api/openapi/spec?output-type=csv",
        { method: "HEAD" },
      );

      expect(result.status).toBe(400);
      expect(result.body.length).toBe(0);
    });

    test("another output-type is served the spec's JSON, as before", async () => {
      const result: RawResult = await request(
        "/api/openapi/spec?output-type=json",
        { headers: { "accept-encoding": "gzip" } },
      );

      expect(result.status).toBe(200);
      expect(result.headers["etag"]).toBe(SPEC.etag);
      expect(JSON.parse(zlib.gunzipSync(result.body).toString("utf8"))).toEqual(
        DOCUMENT,
      );
    });

    test("asked for as JSON afterwards, the spec is served as before", async () => {
      await request("/api/openapi/spec?output-type=csv");

      const result: RawResult = await request("/api/openapi/spec");

      expect(result.status).toBe(200);
      expect(result.body.toString("utf8")).toBe(JSON_TEXT);
    });
  });

  test("serves the kept response: it never builds the spec or keeps the document", async () => {
    await request("/api/openapi/spec", {
      headers: { "accept-encoding": "gzip" },
    });

    expect(OpenAPIUtil.buildOpenAPISpec).not.toHaveBeenCalled();
    expect(LocalCache.getJSON("openapi", "spec")).toBeUndefined();
  });

  test("serves a scoped spec when ?group= is passed", async () => {
    const result: RawResult = await request(
      "/api/openapi/spec?group=incidents,monitors",
      {
        headers: { "accept-encoding": "gzip" },
      },
    );

    expect(result.status).toBe(200);
    expect(OpenAPIUtil.getScopedOpenAPISpecResponse).toHaveBeenCalledWith([
      "incidents",
      "monitors",
    ]);
    expect(result.headers["etag"]).toBe(SCOPED_SPEC.etag);
    expect(JSON.parse(zlib.gunzipSync(result.body).toString("utf8"))).toEqual(
      SCOPED_DOCUMENT,
    );
  });

  test("answers 429 with Retry-After while the spec's thread has too many specs to build", async () => {
    jest
      .mocked(OpenAPIUtil.getScopedOpenAPISpecResponse)
      .mockRejectedValueOnce(
        new OpenAPISpecBusyError(
          "OneUptime is building other OpenAPI specifications. Try again in a few seconds.",
        ),
      );

    const result: RawResult = await request(
      "/api/openapi/spec?group=incidents,slos",
    );

    expect(result.status).toBe(429);
    expect(result.headers["retry-after"]).toBe(
      String(OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS),
    );
    expect(OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS).toBe(10);
    expect(
      JSON.parse(result.body.toString("utf8")) as Record<string, unknown>,
    ).toEqual(
      expect.objectContaining({
        message:
          "OneUptime is building other OpenAPI specifications. Try again in a few seconds.",
      }),
    );

    // Asked again once it can, it is served.
    const again: RawResult = await request(
      "/api/openapi/spec?group=incidents,slos",
    );
    expect(again.status).toBe(200);
  });

  test("passes a spec its thread could not build to the error handler, which answers 500", async () => {
    jest
      .mocked(OpenAPIUtil.getOpenAPISpecResponse)
      .mockRejectedValueOnce(
        new OpenAPISpecBuildError(
          "The OpenAPI specification's thread ended (exit code 1).",
        ),
      );

    const handled: Array<unknown> = [];
    const app: express.Express = express();
    app.use("/api", OpenAPI.getRouter());
    app.use(
      (
        err: unknown,
        _req: express.Request,
        res: express.Response,
        _next: express.NextFunction,
      ) => {
        handled.push(err);
        res.status(500).send({ error: "Server Error" });
      },
    );
    const failingServer: http.Server = http.createServer(app);
    await new Promise<void>((resolve: () => void) => {
      failingServer.listen(0, "127.0.0.1", resolve);
    });

    try {
      const result: RawResult = await requestUrl(
        `http://127.0.0.1:${(failingServer.address() as AddressInfo).port}/api/openapi/spec`,
      );

      expect(result.status).toBe(500);
      expect(handled).toHaveLength(1);
      expect(handled[0]).toBeInstanceOf(OpenAPISpecBuildError);
    } finally {
      await new Promise<void>((resolve: () => void) => {
        failingServer.close(() => {
          resolve();
        });
      });
    }
  });

  test("returns 400 with valid group names when ?group= contains an unknown group", async () => {
    const result: RawResult = await request(
      "/api/openapi/spec?group=does-not-exist",
    );

    expect(result.status).toBe(400);
    const parsed: Record<string, unknown> = JSON.parse(
      result.body.toString("utf8"),
    ) as Record<string, unknown>;
    expect(String(parsed["message"])).toContain("does-not-exist");
    expect(String(parsed["message"])).toContain("core");
    expect(String(parsed["message"])).toContain("incidents");
  });
});
