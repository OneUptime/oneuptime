jest.mock("../../../Server/Utils/Logger", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Logger",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import AppBodyParsers from "../../../Server/Middleware/AppBodyParsers";
import RequestBodyAfterAuthentication from "../../../Server/Middleware/RequestBodyAfterAuthentication";
import UnreadRequestBody from "../../../Server/Middleware/UnreadRequestBody";
import {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
  RequestHandler,
  createExpressApp,
} from "../../../Server/Utils/Express";
import { RequestBodyLimit } from "../../../Server/Utils/RequestBodyLimit";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  BodyServer,
  KIB,
  MIB,
  sendOverHttp,
  SentRequest,
  startBodyServer,
} from "../TestingUtils/RequestBodyOverHttp";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import zlib from "zlib";

/*
 * HOW MANY BYTES OF A BODY THE APP'S PARSERS READ (#12290).
 *
 * OneUptime's own ingest metrics record the size of every telemetry body
 * received, before its coding is undone. For a body the App's parsers read
 * - StartServer before routing, a route after its key - they serialized the
 * parsed body again to measure it: a full JSON.stringify of every batch, of
 * the body as the handler had reshaped it. The parsers now note what they
 * read on the request (OneUptimeRequest.bodyBytesRead): a gzip body's
 * compressed bytes, as they arrived; any other's as body-parser read them.
 * Here every kind of body is sent over HTTP, with a Content-Length and
 * chunked, to a route read as StartServer reads it and to routes read after
 * a key, and each answers with what was noted.
 */

jest.setTimeout(120000);

const LIMIT: RequestBodyLimit = {
  bytes: MIB,
  values: 100000,
  objectsArraysAndStrings: 100000,
};

const answerBytesRead: RequestHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
): void => {
  res.json({
    bodyBytesRead: (req as OneUptimeRequest).bodyBytesRead ?? null,
  });
};

const readAsStartServer: Array<RequestHandler> = [
  (req: ExpressRequest, res: ExpressResponse, next: NextFunction): void => {
    AppBodyParsers.read(req, res, next, LIMIT);
  },
  (req: ExpressRequest, res: ExpressResponse, next: NextFunction): void => {
    AppBodyParsers.readForm(req, res, next, LIMIT);
  },
];

const RANDOM: SeededRandom = seededRandom(12290);

const noise: (bytes: number) => Buffer = (bytes: number): Buffer => {
  const buffer: Buffer = Buffer.alloc(bytes);

  for (let offset: number = 0; offset + 4 <= bytes; offset += 4) {
    buffer.writeUInt32LE(RANDOM(4294967296), offset);
  }

  return buffer;
};

const JSON_TYPE: Record<string, string> = {
  "content-type": "application/json",
};

// Pretty-printed, as some senders send it: what is read is not what JSON.stringify makes of it.
const RECORDS: Buffer = Buffer.from(
  JSON.stringify(
    Array.from({ length: 200 }, (_: unknown, index: number) => {
      return { message: `order ${index} placed`, level: "info", text: "ü 中" };
    }),
    null,
    2,
  ),
);
const LINES: Buffer = Buffer.from(
  Array.from({ length: 300 }, (_: unknown, index: number) => {
    return `<13>1 2026-11-22T10:00:00Z web-01 checkout - - order ${index} placed`;
  }).join("\n"),
);
const NDJSON: Buffer = Buffer.from(
  Array.from({ length: 300 }, (_: unknown, index: number) => {
    return JSON.stringify({ message: `order ${index}`, level: "info" });
  }).join("\n"),
);
const PROTOBUF: Buffer = noise(32 * KIB);
const FORM: Buffer = Buffer.from(
  Array.from({ length: 100 }, (_: unknown, index: number) => {
    return `field${index}=${encodeURIComponent("ü value " + index)}`;
  }).join("&"),
);

interface Body {
  how: string;
  headers: Record<string, string>;
  body: Buffer;
  // What a reader notes: what arrived, but for a coding body-parser undoes itself.
  noted: number;
  // Not JSON, so the Fluent route refuses it (as before): not sent there.
  notForStream?: boolean | undefined;
}

const BODIES: ReadonlyArray<Body> = [
  { how: "JSON", headers: JSON_TYPE, body: RECORDS, noted: RECORDS.length },
  {
    how: "gzip JSON",
    headers: { ...JSON_TYPE, "content-encoding": "gzip" },
    body: zlib.gzipSync(RECORDS),
    noted: zlib.gzipSync(RECORDS).length,
  },
  {
    how: "a form",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: FORM,
    noted: FORM.length,
  },
  {
    how: "protobuf",
    headers: { "content-type": "application/x-protobuf" },
    body: PROTOBUF,
    noted: PROTOBUF.length,
  },
  {
    how: "gzip protobuf",
    headers: {
      "content-type": "application/x-protobuf",
      "content-encoding": "gzip",
    },
    body: zlib.gzipSync(PROTOBUF),
    noted: zlib.gzipSync(PROTOBUF).length,
  },
  {
    how: "gzip lines sent as JSON, as rsyslog's batches are",
    headers: { ...JSON_TYPE, "content-encoding": "gzip" },
    body: zlib.gzipSync(LINES),
    noted: zlib.gzipSync(LINES).length,
    notForStream: true,
  },
  {
    // body-parser inflates it before its verify sees it.
    how: "deflate JSON",
    headers: { ...JSON_TYPE, "content-encoding": "deflate" },
    body: zlib.deflateSync(RECORDS),
    noted: RECORDS.length,
  },
];

let server: BodyServer;

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();

  app.use(UnreadRequestBody.closeConnectionInstead);

  app.post("/before", ...readAsStartServer, answerBytesRead);
  app.post(
    "/after",
    RequestBodyAfterAuthentication.readBody(LIMIT),
    answerBytesRead,
  );
  // As the Fluent route reads its batches.
  app.post(
    "/after-stream",
    RequestBodyAfterAuthentication.readBody(LIMIT, {
      parseGzipJson: true,
      readLines: true,
      readJsonStream: true,
    }),
    answerBytesRead,
  );
  app.post(
    "/after-json",
    RequestBodyAfterAuthentication.readJson(LIMIT),
    answerBytesRead,
  );
  app.post(
    "/after-bytes",
    RequestBodyAfterAuthentication.readBytes(LIMIT),
    answerBytesRead,
  );

  app.use(expressErrorHandler);

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
});

const noted: (sent: SentRequest) => unknown = (sent: SentRequest): unknown => {
  expect(sent.answer.status).toBe(200);
  return (sent.answer.json as { bodyBytesRead: unknown }).bodyBytesRead;
};

describe("the App's parsers note how many bytes of a body they read (#12290)", () => {
  describe.each([
    ["with a Content-Length", false],
    ["chunked", true],
  ])("%s", (_sentAs: string, chunked: boolean) => {
    test.each(BODIES)(
      "$how, read as StartServer reads it, and after a key",
      async (body: Body) => {
        for (const path of body.notForStream
          ? ["/before", "/after"]
          : ["/before", "/after", "/after-stream"]) {
          expect([
            path,
            noted(
              await sendOverHttp(server, {
                path,
                headers: body.headers,
                body: body.body,
                chunked,
              }),
            ),
          ]).toEqual([path, body.noted]);
        }
      },
    );

    test("newline-delimited JSON and text, read a line at a time", async () => {
      for (const [contentType, lines] of [
        ["application/x-ndjson", NDJSON],
        ["text/plain", LINES],
      ] as const) {
        expect(
          noted(
            await sendOverHttp(server, {
              path: "/after-stream",
              headers: { "content-type": contentType },
              body: lines,
              chunked,
            }),
          ),
        ).toBe(lines.length);

        const gzipped: Buffer = zlib.gzipSync(lines);

        expect(
          noted(
            await sendOverHttp(server, {
              path: "/after-stream",
              headers: {
                "content-type": contentType,
                "content-encoding": "gzip",
              },
              body: gzipped,
              chunked,
            }),
          ),
        ).toBe(gzipped.length);
      }
    });

    test("JSON read and parsed after a key (readJson), and bytes kept as bytes (readBytes)", async () => {
      for (const path of ["/after-json", "/after-bytes"]) {
        expect(
          noted(
            await sendOverHttp(server, {
              path,
              headers: JSON_TYPE,
              body: RECORDS,
              chunked,
            }),
          ),
        ).toBe(RECORDS.length);

        const gzipped: Buffer = zlib.gzipSync(RECORDS);

        expect(
          noted(
            await sendOverHttp(server, {
              path,
              headers: { ...JSON_TYPE, "content-encoding": "gzip" },
              body: gzipped,
              chunked,
            }),
          ),
        ).toBe(gzipped.length);
      }
    });
  });

  test("a body no parser reads is noted as read by none", async () => {
    expect(
      noted(
        await sendOverHttp(server, {
          path: "/before",
          headers: { "content-type": "text/plain" },
          body: LINES,
        }),
      ),
    ).toBeNull();
  });

  test("an empty gzip body is noted as no bytes", async () => {
    expect(
      noted(
        await sendOverHttp(server, {
          path: "/before",
          headers: { ...JSON_TYPE, "content-encoding": "gzip" },
          body: Buffer.alloc(0),
        }),
      ),
    ).toBe(0);
  });
});
