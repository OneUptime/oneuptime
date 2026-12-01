/*
 * A JSON-RPC BODY IS READ AS JSON WHATEVER ITS LABEL - text/plain,
 * application/octet-stream, or none at all - over HTTP, through
 * StartServer's own middleware as the App mounts it, and the real MCP route.
 *
 * OpenAI's plugin review scan posts to the MCP endpoint with Python's
 * aiohttp, a wildcard Accept and a Content-Type other than application/json.
 * The App's body parsers read only a body labelled JSON, and the MCP SDK
 * answers any other label 415, "Content-Type must be application/json":
 * every scan of the OneUptime plugin failed there, three tries a scan
 * (December 2026). A label that says the body is something else - a form,
 * XML - is still refused, and a POST with nothing in it is answered as it
 * always was.
 */
// Tool calls would reach the API: none is made here.
jest.mock("../Services/OneUptimeApiService");
jest.mock("Common/Server/Utils/Logger", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Logger",
  ) as Record<string, unknown>;
  return {
    ...actual,
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

// No Valkey: the MCP endpoint's rate limit is let through.
jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn().mockReturnValue(null),
      isConnected: jest.fn().mockReturnValue(false),
    },
  };
});

import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import {
  BodyAnswer,
  BodyServer,
  SentRequest,
  sendOverHttp,
  startBodyServer,
} from "Common/Tests/Server/TestingUtils/RequestBodyOverHttp";
import { setupMCPRoutes } from "../Handlers/RouteHandler";
import { McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import zlib from "zlib";

jest.setTimeout(60000);

const TOOLS: Array<McpToolInfo> = [
  {
    name: "create_project",
    description: "Create a new project",
    inputSchema: {
      type: "object",
      properties: { name: { type: "string" } },
    },
    modelName: "Project",
    operation: OneUptimeOperation.Create,
    modelType: ModelType.Database,
    singularName: "Project",
    pluralName: "Projects",
    tableName: "Project",
    apiPath: "/project",
  },
];

const INITIALIZE: Buffer = Buffer.from(
  JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "a-review-scan", version: "0.1" },
    },
  }),
);

const LIST_TOOLS: Buffer = Buffer.from(
  JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list" }),
);

// What the review scan sent with its body, but for its Content-Type.
const SCAN_USER_AGENT: string = "Python/3.13 aiohttp/3.14.4";
const SCAN_HEADERS: Record<string, string> = {
  accept: "*/*",
  "user-agent": SCAN_USER_AGENT,
};

// What an MCP client that follows the spec sends.
const SPEC_ACCEPT: string = "application/json, text/event-stream";

let server: BodyServer;

beforeAll(async () => {
  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();

  setupMCPRoutes(app, TOOLS);
  app.use(expressErrorHandler);

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
});

beforeEach(() => {
  jest.clearAllMocks();
});

type MockCalls = { mock: { calls: Array<Array<unknown>> } };

// Every line logged at a level, as one text.
function loggedAt(level: "info" | "warn" | "error" | "debug"): string {
  return (logger[level] as unknown as MockCalls).mock.calls
    .flat()
    .map((entry: unknown) => {
      return typeof entry === "string" ? entry : JSON.stringify(entry);
    })
    .join("\n");
}

async function post(
  headers: Record<string, string>,
  body: Buffer,
): Promise<BodyAnswer> {
  const sent: SentRequest = await sendOverHttp(server, {
    path: "/mcp",
    headers: headers,
    body: body,
  });

  expect(sent.answer.clientError).toBeNull();

  return sent.answer;
}

function initializeAnswered(answer: BodyAnswer): void {
  expect(answer.status).toBe(200);
  expect(answer.json).toMatchObject({
    jsonrpc: "2.0",
    id: 1,
    result: { serverInfo: { name: "oneuptime-mcp" } },
  });
}

describe("the review scan's request: a JSON-RPC body not labelled JSON", () => {
  test.each([
    "text/plain; charset=utf-8",
    "text/plain",
    "TEXT/PLAIN;charset=UTF-8",
    "application/octet-stream",
  ])(
    "a body labelled %s is answered as the same body labelled application/json",
    async (contentType: string) => {
      const asJson: BodyAnswer = await post(
        { ...SCAN_HEADERS, "content-type": "application/json" },
        INITIALIZE,
      );
      const labelled: BodyAnswer = await post(
        { ...SCAN_HEADERS, "content-type": contentType },
        INITIALIZE,
      );

      initializeAnswered(asJson);
      initializeAnswered(labelled);
      expect(labelled.json).toEqual(asJson.json);
      expect(logger.error).not.toHaveBeenCalled();
    },
  );

  test("a body sent with no Content-Type is answered", async () => {
    initializeAnswered(await post({ ...SCAN_HEADERS }, INITIALIZE));
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("a client that asks for the event stream gets it, labelled text/plain", async () => {
    initializeAnswered(
      await post(
        { accept: SPEC_ACCEPT, "content-type": "text/plain; charset=utf-8" },
        INITIALIZE,
      ),
    );
  });

  test("tools/list labelled text/plain lists the tools", async () => {
    const answer: BodyAnswer = await post(
      { ...SCAN_HEADERS, "content-type": "text/plain; charset=utf-8" },
      LIST_TOOLS,
    );

    expect(answer.status).toBe(200);
    expect(answer.json).toMatchObject({
      id: 2,
      result: { tools: [{ name: "create_project" }] },
    });
  });

  test("a gzip body labelled text/plain is answered as the same body uncompressed", async () => {
    initializeAnswered(
      await post(
        {
          ...SCAN_HEADERS,
          "content-type": "text/plain; charset=utf-8",
          "content-encoding": "gzip",
        },
        zlib.gzipSync(INITIALIZE),
      ),
    );
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("the diagnostics name the label the client sent, not the one it was read under", async () => {
    await post(
      { ...SCAN_HEADERS, "content-type": "text/plain; charset=utf-8" },
      INITIALIZE,
    );

    const info: string = loggedAt("info");

    expect(info).toContain("as JSON");
    expect(info).toContain("contentType=text/plain; charset=utf-8");
    expect(info).toContain(`userAgent=${SCAN_USER_AGENT}`);
    expect(info).not.toContain("contentType=application/json");
  });
});

describe("what is still refused", () => {
  test("a body labelled text/plain that is not JSON is refused 400, not 415, and not logged at error", async () => {
    const answer: BodyAnswer = await post(
      { ...SCAN_HEADERS, "content-type": "text/plain" },
      Buffer.from("this is not JSON"),
    );

    expect(answer.status).toBe(400);
    expect(logger.error).not.toHaveBeenCalled();
  });

  test.each(["application/xml", "application/x-www-form-urlencoded"])(
    "a body labelled %s is still refused 415, and the log names that label",
    async (contentType: string) => {
      const answer: BodyAnswer = await post(
        { ...SCAN_HEADERS, "content-type": contentType },
        INITIALIZE,
      );

      expect(answer.status).toBe(415);
      expect(loggedAt("error")).toContain(`contentType=${contentType}`);
    },
  );

  test("a POST with nothing in it is answered as it always was", async () => {
    // Sent with a Content-Length of 0, and no Content-Type.
    const answer: BodyAnswer = await post({ ...SCAN_HEADERS }, Buffer.alloc(0));

    expect(answer.status).toBe(415);
    expect(loggedAt("info")).not.toContain("as JSON");
  });
});
