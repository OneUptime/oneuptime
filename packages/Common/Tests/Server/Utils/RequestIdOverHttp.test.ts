jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

import ConfigLogFormat from "../../../Server/Types/ConfigLogFormat";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import logger from "../../../Server/Utils/Logger";
import Response from "../../../Server/Utils/Response";
import StartServer from "../../../Server/Utils/StartServer";
import BadDataException from "../../../Types/Exception/BadDataException";
import ServerException from "../../../Types/Exception/ServerException";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import { getUnexplainedServerErrorMessage } from "../../../Types/Exception/UnexplainedError";
import {
  BodyServer,
  startBodyServer,
} from "../TestingUtils/RequestBodyOverHttp";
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
import http from "http";

/*
 * ONE ID A REQUEST, AND THE REFERENCE OF EVERY FAILURE, OVER HTTP (#12828).
 *
 * Through StartServer's own middleware - as every OneUptime service mounts
 * it - with its error handler, the real logger and a real HTTP client:
 *
 *   - a request that comes with a well-formed X-Request-Id (the ingress's)
 *     is answered with it, and any other with an id of its own;
 *   - every failure of the server's is answered with the reference, the
 *     id's first eight hex digits, beside its message, and the line that
 *     logged the error carries it, with the stack: a search of the logs for
 *     the reference finds what failed, not only a line that points at it;
 *   - a refusal of what the client sent is answered as it was.
 */

jest.setTimeout(120000);

const ID: string = "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d";
const REFERENCE: string = "1a2b3c4d";

const UUID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

interface Answer {
  status: number;
  requestId: string | undefined;
  json: unknown;
}

let server: BodyServer;
let errorLines: Array<string> = [];

beforeAll(async () => {
  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();

  app.get(
    "/request-ids/answered",
    (_req: ExpressRequest, res: ExpressResponse) => {
      res.json({ answered: true });
    },
  );
  app.post(
    "/request-ids/server-fault/answered",
    (req: ExpressRequest, res: ExpressResponse) => {
      Response.sendErrorResponse(
        req,
        res,
        new ServerException("The queue did not take the job."),
      );
    },
  );
  app.post(
    "/request-ids/server-fault/handed-on",
    (_req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
      next(
        new ServiceUnavailableException("The mail provider did not answer."),
      );
    },
  );
  app.post(
    "/request-ids/server-fault/unexplained",
    (_req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
      next(new TypeError("Cannot read properties of undefined (reading 'id')"));
    },
  );
  app.post(
    "/request-ids/refused",
    (req: ExpressRequest, res: ExpressResponse) => {
      Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Pick at least one probe."),
      );
    },
  );

  await StartServer.addDefaultRoutes();

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
});

beforeEach(() => {
  errorLines = [];

  jest.spyOn(logger, "getLogLevel").mockReturnValue(ConfigLogLevel.ERROR);
  jest.spyOn(console, "error").mockImplementation((line: unknown): void => {
    errorLines.push(String(line));
  });

  for (const method of ["warn", "info", "debug", "trace"] as const) {
    jest.spyOn(console, method).mockImplementation((): void => {});
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

// A request through the App, with `headers`: its status, its id and its JSON.
const send: (
  method: string,
  path: string,
  headers?: Record<string, string>,
) => Promise<Answer> = (
  method: string,
  path: string,
  headers: Record<string, string> = {},
): Promise<Answer> => {
  return new Promise<Answer>(
    (resolve: (answer: Answer) => void, reject: (error: Error) => void) => {
      const outgoing: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: server.port,
          path: path,
          method: method,
          headers: { "content-type": "application/json", ...headers },
        },
        (response: http.IncomingMessage) => {
          let text: string = "";

          response.setEncoding("utf8");
          response.on("data", (chunk: string) => {
            text += chunk;
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              requestId: response.headers["x-request-id"] as string | undefined,
              json: text ? JSON.parse(text) : null,
            });
          });
        },
      );

      outgoing.on("error", reject);
      outgoing.end(method === "GET" ? undefined : "{}");
    },
  );
};

// The error lines that hold `words`.
const errorLinesWith: (words: string) => Array<string> = (
  words: string,
): Array<string> => {
  return errorLines.filter((line: string): boolean => {
    return line.includes(words);
  });
};

describe("every answer says the request's id", () => {
  test("a well-formed X-Request-Id, as the ingress sends it, comes back as it went", async () => {
    for (const id of [ID, "3f2a9c41b07e4d6f8a1b2c3d4e5f6a7b"]) {
      const answer: Answer = await send("GET", "/request-ids/answered", {
        "X-Request-Id": id,
      });

      expect({ status: answer.status, requestId: answer.requestId }).toEqual({
        status: 200,
        requestId: id,
      });
    }
  });

  test("a request with none, or with one that is not well formed, is answered with an id of its own", async () => {
    const answers: Array<Answer> = [
      await send("GET", "/request-ids/answered"),
      await send("GET", "/request-ids/answered", { "X-Request-Id": "abc" }),
      await send("GET", "/request-ids/answered", {
        "X-Request-Id": '1a2b3c4d" level="INFO',
      }),
      await send("GET", "/request-ids/answered", {
        "X-Request-Id": `1a2b3c4d${"a".repeat(200)}`,
      }),
    ];

    for (const answer of answers) {
      expect(answer.requestId).toMatch(UUID);
    }
  });

  test("so does a page nothing answers, and a refusal", async () => {
    const missing: Answer = await send("GET", "/request-ids/no-such-page", {
      "X-Request-Id": ID,
    });
    const refused: Answer = await send("POST", "/request-ids/refused", {
      "X-Request-Id": ID,
    });

    expect(missing.status).toBe(404);
    expect(missing.requestId).toBe(ID);
    expect(refused.requestId).toBe(ID);
  });
});

describe("every failure of the server's names its reference, and its own error line carries it", () => {
  test("one the route answered (Response.sendErrorResponse): its words and the reference; its line, the stack", async () => {
    const answer: Answer = await send(
      "POST",
      "/request-ids/server-fault/answered",
      { "X-Request-Id": ID },
    );

    expect(answer.status).toBe(500);
    expect(answer.json).toEqual({
      message: "The queue did not take the job.",
      reference: REFERENCE,
    });

    // The error's own line, found by the reference: what failed, then its stack.
    const [line] = errorLinesWith(`[ref ${REFERENCE}]`);

    expect(line).toBeDefined();
    expect(line!.split("\n")[0]).toMatch(
      new RegExp(
        `^\\S+ ERROR \\[ref ${REFERENCE}\\] \\S*Error: The queue did not take the job\\.$`,
      ),
    );
    expect(line).toMatch(/\n\s+at /);
  });

  test("one handed on to the error handler: the same", async () => {
    const answer: Answer = await send(
      "POST",
      "/request-ids/server-fault/handed-on",
      { "X-Request-Id": ID },
    );

    expect(answer.status).toBe(503);
    expect(answer.json).toEqual({
      error: "The mail provider did not answer.",
      reference: REFERENCE,
    });
    const stackFrame: RegExp = /\n\s+at /;

    expect(
      errorLinesWith(`[ref ${REFERENCE}]`).filter((line: string): boolean => {
        return (
          line.includes("The mail provider did not answer.") &&
          stackFrame.test(line)
        );
      }),
    ).toHaveLength(1);
  });

  test("one nobody explained keeps the #6836 sentence; the TypeError's own line carries the reference too", async () => {
    const answer: Answer = await send(
      "POST",
      "/request-ids/server-fault/unexplained",
      { "X-Request-Id": ID },
    );

    expect(answer.status).toBe(500);
    expect(answer.json).toEqual({
      error: getUnexplainedServerErrorMessage(REFERENCE),
      reference: REFERENCE,
    });
    expect(
      errorLinesWith(`[ref ${REFERENCE}] TypeError: Cannot read properties`),
    ).toHaveLength(1);
  });

  test("with LOG_FORMAT=json, the error's line has the reference and the request's whole id", async () => {
    jest.spyOn(logger, "getLogFormat").mockReturnValue(ConfigLogFormat.JSON);

    await send("POST", "/request-ids/server-fault/handed-on", {
      "X-Request-Id": ID,
    });

    const records: Array<Record<string, unknown>> = errorLines.map(
      (line: string): Record<string, unknown> => {
        return JSON.parse(line) as Record<string, unknown>;
      },
    );

    expect(
      records.filter((record: Record<string, unknown>): boolean => {
        return (
          record["reference"] === REFERENCE &&
          record["requestId"] === ID &&
          String(record["message"]).includes(
            "The mail provider did not answer.",
          )
        );
      }),
    ).toHaveLength(1);
  });

  test("a refusal is answered as it was: no reference, and no error line", async () => {
    const answer: Answer = await send("POST", "/request-ids/refused", {
      "X-Request-Id": ID,
    });

    expect(answer.status).toBe(400);
    expect(answer.json).toEqual({ message: "Pick at least one probe." });
    expect(errorLines).toEqual([]);
  });
});
