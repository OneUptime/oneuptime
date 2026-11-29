import {
  describe,
  it,
  expect,
  beforeAll,
  afterAll,
  afterEach,
  jest,
} from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";

jest.mock("../Services/OneUptimeApiService");
jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
      debug: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import { createExpressApp } from "Common/Server/Utils/Express";
import McpOAuthRateLimit, {
  McpOAuthRateLimitBucket,
  McpOAuthRateLimitOutcome,
} from "Common/Server/Middleware/McpOAuthRateLimit";
import { setupMCPRoutes } from "../Handlers/RouteHandler";
import { McpToolInfo } from "../Types/McpTypes";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import ModelType from "../Types/ModelType";

const TOOLS: McpToolInfo[] = [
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

describe("POST /mcp rate limiting", () => {
  let server: http.Server;
  let port: number;

  beforeAll(async () => {
    const app: ReturnType<typeof createExpressApp> = createExpressApp();
    setupMCPRoutes(app, TOOLS);
    await new Promise<void>((resolve: () => void) => {
      server = app.listen(0, () => {
        port = (server.address() as AddressInfo).port;
        resolve();
      });
    });
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function postMcp(headers: Record<string, string> = {}): Promise<{
    status: number;
    retryAfter: string | undefined;
    body: Record<string, unknown>;
  }> {
    return new Promise(
      (
        resolve: (value: {
          status: number;
          retryAfter: string | undefined;
          body: Record<string, unknown>;
        }) => void,
        reject: (reason?: unknown) => void,
      ) => {
        const payload: string = JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "tools/list",
          params: {},
        });

        const req: http.ClientRequest = http.request(
          {
            hostname: "127.0.0.1",
            port,
            path: "/mcp",
            method: "POST",
            headers: {
              "content-type": "application/json",
              accept: "application/json, text/event-stream",
              "content-length": Buffer.byteLength(payload),
              ...headers,
            },
          },
          (res: http.IncomingMessage) => {
            const chunks: Array<Buffer> = [];
            res.on("data", (chunk: Buffer) => {
              chunks.push(chunk);
            });
            res.on("end", () => {
              const raw: string = Buffer.concat(chunks).toString("utf8");
              let body: Record<string, unknown> = {};
              try {
                body = JSON.parse(raw) as Record<string, unknown>;
              } catch {
                body = { raw };
              }
              resolve({
                status: res.statusCode || 0,
                retryAfter: res.headers["retry-after"] as string | undefined,
                body,
              });
            });
          },
        );

        req.on("error", reject);
        req.write(payload);
        req.end();
      },
    );
  }

  it("returns 429 JSON-RPC error with Retry-After when McpRequest bucket is rate-limited", async () => {
    const consumeSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(McpOAuthRateLimit, "consume")
      .mockResolvedValue({
        outcome: McpOAuthRateLimitOutcome.RateLimited,
        retryAfterSeconds: 42,
        isFirstRejectionInWindow: true,
      });

    const response: {
      status: number;
      retryAfter: string | undefined;
      body: Record<string, unknown>;
    } = await postMcp({ "x-api-key": "test-mcp-key" });

    expect(consumeSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        bucket: McpOAuthRateLimitBucket.McpRequest,
        credentialKey: expect.any(String),
      }),
    );
    expect(response.status).toBe(429);
    expect(response.retryAfter).toBe("42");
    expect(response.body).toEqual({
      jsonrpc: "2.0",
      error: {
        code: -32000,
        message: "Too many MCP requests. Please try again later.",
      },
      id: null,
    });
  });

  it("fails open and serves requests normally when Redis is unavailable", async () => {
    jest.spyOn(McpOAuthRateLimit, "consume").mockResolvedValue({
      outcome: McpOAuthRateLimitOutcome.CounterUnavailable,
    });

    const response: {
      status: number;
      retryAfter: string | undefined;
      body: Record<string, unknown>;
    } = await postMcp();

    expect(response.status).toBe(200);
  });
});
