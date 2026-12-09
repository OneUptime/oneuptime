import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import http from "http";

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
  };
});

import ApiKeyPermissionService from "Common/Server/Services/ApiKeyPermissionService";
import ApiKeyService from "Common/Server/Services/ApiKeyService";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import McpEventBroadcaster, {
  AgentEventWebhookStore,
} from "Common/Server/Utils/Mcp/McpEventBroadcaster";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import {
  AgentEventWebhookSubscription,
  MCP_EVENT_REDACTED_PLACEHOLDER,
  McpClosedLoopEvent,
} from "Common/Types/Mcp/McpClosedLoopEvent";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { setSseHeartbeatIntervalMsForTests } from "../Handlers/McpEventsRouteHandler";
import OAuthTestHarness, {
  ConnectedClient,
  HttpResult,
  TestMember,
  TestProject,
} from "./OAuth/Helpers/OAuthTestHarness";

const SERVICE_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const SERVICE_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const REPO_A: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const API_KEY_A: string = "80000000-0000-4000-8000-000000000101";
const API_KEY_ID_A: ObjectID = new ObjectID(
  "80000000-0000-4000-8000-000000000102",
);
const API_KEY_READONLY: string = "80000000-0000-4000-8000-000000000103";
const API_KEY_ID_READONLY: ObjectID = new ObjectID(
  "80000000-0000-4000-8000-000000000104",
);
const API_KEY_NONE: string = "80000000-0000-4000-8000-000000000105";
const API_KEY_ID_NONE: ObjectID = new ObjectID(
  "80000000-0000-4000-8000-000000000106",
);

const FAKE_GITHUB_PAT: string = ["ghp", "1234567890abcdef1234567890"].join("_");
const FAKE_CUSTOM_SECRET: string = [
  "whsec",
  "route",
  "test",
  "secret",
  "0123456789",
].join("_");

const PUBLIC_WEBHOOK_TARGET: WebhookTarget = {
  url: new URL("https://coding-agent.example.com/events"),
  addresses: [{ address: "93.184.216.34", family: 4 }],
};

class InMemoryWebhookStore implements AgentEventWebhookStore {
  private readonly subs: Map<string, Array<AgentEventWebhookSubscription>> =
    new Map<string, Array<AgentEventWebhookSubscription>>();
  private readonly dedupe: Set<string> = new Set<string>();

  public async listByProject(
    projectId: string,
  ): Promise<Array<AgentEventWebhookSubscription>> {
    return (this.subs.get(projectId) || []).map(
      (s: AgentEventWebhookSubscription): AgentEventWebhookSubscription => {
        return { ...s };
      },
    );
  }

  public async saveForProject(
    projectId: string,
    subscriptions: Array<AgentEventWebhookSubscription>,
  ): Promise<void> {
    if (subscriptions.length === 0) {
      this.subs.delete(projectId);
      return;
    }
    this.subs.set(
      projectId,
      subscriptions.map(
        (s: AgentEventWebhookSubscription): AgentEventWebhookSubscription => {
          return { ...s };
        },
      ),
    );
  }

  public async claimDeliveryDedupeKey(dedupeKey: string): Promise<boolean> {
    if (this.dedupe.has(dedupeKey)) {
      return false;
    }
    this.dedupe.add(dedupeKey);
    return true;
  }
}

interface SseStreamHandle {
  status: number;
  headers: http.IncomingHttpHeaders;
  getBuffer: () => string;
  waitForText: (substring: string, timeoutMs?: number) => Promise<void>;
  close: () => Promise<void>;
}

function openSseStream(
  origin: string,
  path: string,
  headers: Record<string, string>,
): Promise<SseStreamHandle> {
  const url: URL = new URL(path, origin);

  return new Promise<SseStreamHandle>(
    (
      resolve: (handle: SseStreamHandle) => void,
      reject: (error: Error) => void,
    ): void => {
      const req: http.ClientRequest = http.request(
        {
          hostname: url.hostname,
          port: url.port,
          path: `${url.pathname}${url.search}`,
          method: "GET",
          headers: {
            Accept: "text/event-stream",
            ...headers,
          },
        },
        (res: http.IncomingMessage): void => {
          let buffer: string = "";
          const waiters: Array<{
            substring: string;
            resolve: () => void;
            timer: ReturnType<typeof setTimeout>;
          }> = [];

          res.setEncoding("utf8");
          res.on("data", (chunk: string): void => {
            buffer += chunk;

            for (let idx: number = waiters.length - 1; idx >= 0; idx--) {
              const waiter: (typeof waiters)[number] = waiters[idx]!;
              if (buffer.includes(waiter.substring)) {
                clearTimeout(waiter.timer);
                waiters.splice(idx, 1);
                waiter.resolve();
              }
            }
          });

          const waitForText: (
            substring: string,
            timeoutMs?: number,
          ) => Promise<void> = (
            substring: string,
            timeoutMs: number = 3_000,
          ): Promise<void> => {
            if (buffer.includes(substring)) {
              return Promise.resolve();
            }

            return new Promise<void>(
              (
                resolveWait: () => void,
                rejectWait: (err: Error) => void,
              ): void => {
                const timer: ReturnType<typeof setTimeout> = setTimeout(
                  (): void => {
                    rejectWait(
                      new Error(
                        `Timed out waiting for "${substring}" in SSE stream. Received so far:\n${buffer}`,
                      ),
                    );
                  },
                  timeoutMs,
                );

                waiters.push({
                  substring,
                  resolve: resolveWait,
                  timer,
                });
              },
            );
          };

          const close: () => Promise<void> = (): Promise<void> => {
            return new Promise<void>((resolveClose: () => void): void => {
              for (const waiter of waiters) {
                clearTimeout(waiter.timer);
              }
              waiters.length = 0;

              if (res.destroyed && req.destroyed) {
                resolveClose();
                return;
              }

              res.once("close", (): void => {
                resolveClose();
              });
              req.destroy();
              res.destroy();
              setTimeout(resolveClose, 30);
            });
          };

          resolve({
            status: res.statusCode || 0,
            headers: res.headers,
            getBuffer: (): string => {
              return buffer;
            },
            waitForText,
            close,
          });
        },
      );

      req.on("error", (err: Error): void => {
        reject(err);
      });
      req.end();
    },
  );
}

async function waitUntil(
  predicate: () => boolean,
  timeoutMs: number = 2_000,
): Promise<void> {
  const deadline: number = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) {
      return;
    }
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 15);
    });
  }
  throw new Error("Timed out waiting for condition.");
}

function makeEvent(
  projectId: string,
  overrides: Partial<McpClosedLoopEvent> = {},
): McpClosedLoopEvent {
  return {
    eventId: "evt-route-1",
    type: "fix.regressed",
    timestamp: "2026-12-07T15:30:00.000Z",
    projectId,
    serviceId: SERVICE_A,
    serviceName: "billing-api",
    codeRepositoryId: REPO_A,
    repositoryFullName: "acme/billing",
    pullRequestNumber: 55,
    pullRequestUrl: "https://github.com/acme/billing/pull/55",
    severity: "high",
    summary: "Fix PR #55 regressed after deploy",
    details: {
      pullRequestRecordId: "pr-55",
      productionStatus: "Regressed",
    },
    deepLinkUrl: `https://app.example.com/${projectId}/ai/runs/run-55`,
    isPrivateRecord: false,
    ...overrides,
  };
}

describe("MCP closed-loop SSE events and outbound webhook routes", () => {
  let harness: OAuthTestHarness;
  let memberA: TestMember;
  let projectA: TestProject;
  let memberB: TestMember;
  let projectB: TestProject;
  let findApiKeySpy: ReturnType<typeof jest.spyOn>;
  let markUsedSpy: ReturnType<typeof jest.spyOn>;
  let findApiKeyPermsSpy: ReturnType<typeof jest.spyOn>;
  let savedReadOnly: string | undefined;
  let savedAllowDestructive: string | undefined;

  beforeAll(async () => {
    savedReadOnly = process.env["MCP_READ_ONLY"];
    savedAllowDestructive = process.env["MCP_ALLOW_DESTRUCTIVE"];
    harness = await OAuthTestHarness.start();
  });

  afterAll(async () => {
    setSseHeartbeatIntervalMsForTests(null);
    McpEventBroadcaster.resetForTests();

    if (savedReadOnly === undefined) {
      delete process.env["MCP_READ_ONLY"];
    } else {
      process.env["MCP_READ_ONLY"] = savedReadOnly;
    }

    if (savedAllowDestructive === undefined) {
      delete process.env["MCP_ALLOW_DESTRUCTIVE"];
    } else {
      process.env["MCP_ALLOW_DESTRUCTIVE"] = savedAllowDestructive;
    }

    await harness.stop();
  });

  beforeEach(() => {
    delete process.env["MCP_READ_ONLY"];
    delete process.env["MCP_ALLOW_DESTRUCTIVE"];
    setSseHeartbeatIntervalMsForTests(null);
    McpEventBroadcaster.resetForTests();
    McpEventBroadcaster.setWebhookStoreForTests(new InMemoryWebhookStore());
    harness.reset();

    ({ member: memberA, project: projectA } = harness.addMemberWithProject({
      projectName: "Project Alpha",
    }));
    ({ member: memberB, project: projectB } = harness.addMemberWithProject({
      projectName: "Project Beta",
    }));

    findApiKeySpy = jest
      .spyOn(ApiKeyService, "findApiKey")
      .mockImplementation(async (apiKey: ObjectID) => {
        const keyStr: string = apiKey.toString();
        if (keyStr === API_KEY_A) {
          return {
            id: API_KEY_ID_A,
            projectId: projectA.id,
            name: "Agent Full Key",
          };
        }
        if (keyStr === API_KEY_READONLY) {
          return {
            id: API_KEY_ID_READONLY,
            projectId: projectA.id,
            name: "Agent ReadOnly Key",
          };
        }
        if (keyStr === API_KEY_NONE) {
          return {
            id: API_KEY_ID_NONE,
            projectId: projectA.id,
            name: "Empty Key",
          };
        }
        return null;
      });

    markUsedSpy = jest.spyOn(ApiKeyService, "markUsed").mockResolvedValue();

    findApiKeyPermsSpy = jest
      .spyOn(ApiKeyPermissionService, "findPermissionsByApiKeyId")
      .mockImplementation(async (apiKeyId: ObjectID) => {
        if (apiKeyId.toString() === API_KEY_ID_A.toString()) {
          return [
            {
              permission: Permission.ProjectAdmin,
              labelIds: [],
              isBlockPermission: false,
            },
          ] as never;
        }
        if (apiKeyId.toString() === API_KEY_ID_READONLY.toString()) {
          return [
            {
              permission: Permission.CodeViewer,
              labelIds: [],
              isBlockPermission: false,
            },
          ] as never;
        }
        return [] as never;
      });
  });

  afterEach(() => {
    findApiKeySpy.mockRestore();
    markUsedSpy.mockRestore();
    findApiKeyPermsSpy.mockRestore();
    setSseHeartbeatIntervalMsForTests(null);
    McpEventBroadcaster.resetForTests();
  });

  describe("existing GET /mcp compatibility", () => {
    it("still returns 405 for GET /mcp with Accept: text/event-stream", async () => {
      const response: HttpResult = await harness.request("/mcp", {
        method: "GET",
        headers: { Accept: "text/event-stream" },
      });

      expect(response.status).toBe(405);
    });
  });

  describe("GET /mcp/events SSE stream", () => {
    it("refuses unauthenticated requests with 401 and Bearer challenge when OAuth is enabled", async () => {
      const response: HttpResult = await harness.request("/mcp/events", {
        method: "GET",
        headers: { Accept: "text/event-stream" },
      });

      expect(response.status).toBe(401);
      expect(response.headers.get("www-authenticate")).toContain("Bearer ");
      expect(response.headers.get("cache-control")).toBe("no-store");
    });

    it("refuses invalid API keys (401), permissionless keys (403), and blocked projects (403)", async () => {
      const badKey: HttpResult = await harness.request("/mcp/events", {
        headers: { "x-api-key": "not-a-uuid" },
      });
      expect(badKey.status).toBe(401);

      const noPermKey: HttpResult = await harness.request("/mcp/events", {
        headers: { "x-api-key": API_KEY_NONE },
      });
      expect(noPermKey.status).toBe(403);

      harness.setProjectBlocked(projectA, true);
      const blocked: HttpResult = await harness.request("/mcp/events", {
        headers: { "x-api-key": API_KEY_A },
      });
      expect(blocked.status).toBe(403);
    });

    it("rejects unknown filter event types with 400 and cross-tenant projectId query with 403", async () => {
      const badType: HttpResult = await harness.request(
        "/mcp/events?types=fix.regressed,bogus.event",
        {
          headers: { "x-api-key": API_KEY_A },
        },
      );
      expect(badType.status).toBe(400);
      expect(badType.json.error).toBe("invalid_filter");

      const crossTenant: HttpResult = await harness.request(
        `/mcp/events?projectId=${projectB.id.toString()}`,
        {
          headers: { "x-api-key": API_KEY_A },
        },
      );
      expect(crossTenant.status).toBe(403);
    });

    it("streams filtered, tenant-isolated, redacted, and scrubbed SSE frames over OAuth and cleans up on disconnect", async () => {
      const clientA: ConnectedClient = await harness.connect({
        member: memberA,
        project: projectA,
        access: "read",
      });

      const stream: SseStreamHandle = await openSseStream(
        harness.origin,
        `/mcp/events?types=fix.regressed,insight.code_fault&serviceId=${SERVICE_A}&repositoryId=${REPO_A}`,
        { Authorization: `Bearer ${clientA.accessToken}` },
      );

      try {
        expect(stream.status).toBe(200);
        expect(stream.headers["content-type"]).toContain("text/event-stream");
        expect(stream.headers["cache-control"]).toContain("no-cache");

        await stream.waitForText(": connected");
        expect(
          McpEventBroadcaster.getActiveSubscriberCount(projectA.id.toString()),
        ).toBe(1);

        // Project B event MUST NOT reach Project A's stream.
        await McpEventBroadcaster.publish(
          makeEvent(projectB.id.toString(), { eventId: "evt-other-tenant" }),
        );

        // Wrong serviceId in Project A MUST NOT match filter.
        await McpEventBroadcaster.publish(
          makeEvent(projectA.id.toString(), {
            eventId: "evt-wrong-service",
            serviceId: SERVICE_B,
          }),
        );

        // Matching event with secret gets scrubbed.
        await McpEventBroadcaster.publish(
          makeEvent(projectA.id.toString(), {
            eventId: "evt-match-public",
            summary: `Fix failed calling API with ${FAKE_GITHUB_PAT}`,
          }),
        );

        // Matching private-record event gets redacted.
        await McpEventBroadcaster.publish(
          makeEvent(projectA.id.toString(), {
            eventId: "evt-match-private",
            type: "insight.code_fault",
            isPrivateRecord: true,
            summary: "Secret customer invoice dump",
            details: {
              insightId: "ins-priv-9",
              stackTrace: "PrivateStackFrame at secrets.ts:10",
            },
          }),
        );

        await stream.waitForText("evt-match-private");
        const wire: string = stream.getBuffer();

        expect(wire).toContain("id: evt-match-public\nevent: fix.regressed\n");
        expect(wire).toContain(
          "id: evt-match-private\nevent: insight.code_fault\n",
        );
        expect(wire).not.toContain("evt-other-tenant");
        expect(wire).not.toContain("evt-wrong-service");
        expect(wire).not.toContain(FAKE_GITHUB_PAT);
        expect(wire).toContain(MCP_EVENT_REDACTED_PLACEHOLDER);
        expect(wire).not.toContain("Secret customer invoice dump");
        expect(wire).not.toContain("PrivateStackFrame");
        expect(wire).toContain('"redacted":true');
      } finally {
        await stream.close();
      }

      await waitUntil((): boolean => {
        return (
          McpEventBroadcaster.getActiveSubscriberCount(
            projectA.id.toString(),
          ) === 0
        );
      });
      expect(McpEventBroadcaster.getActiveSubscriberCount()).toBe(0);
    });

    it("authenticates SSE streams via API key, emits periodic heartbeats, and enforces per-project caps", async () => {
      setSseHeartbeatIntervalMsForTests(40);
      McpEventBroadcaster.setLimitsForTests({ maxSubscribersPerProject: 1 });

      const stream: SseStreamHandle = await openSseStream(
        harness.origin,
        "/mcp/events",
        { "x-api-key": API_KEY_A },
      );

      try {
        expect(stream.status).toBe(200);
        await stream.waitForText(": heartbeat ");

        // Second concurrent stream for same project hits cap with 429.
        const second: HttpResult = await harness.request("/mcp/events", {
          headers: { "x-api-key": API_KEY_A },
        });
        expect(second.status).toBe(429);
        expect(second.json.error).toBe("project_limit_reached");
      } finally {
        await stream.close();
      }

      await waitUntil((): boolean => {
        return McpEventBroadcaster.getActiveSubscriberCount() === 0;
      });
    });
  });

  describe("Webhook subscription CRUD routes (/mcp/webhooks)", () => {
    it("enforces authentication, OAuth write scope, and API key write permissions", async () => {
      const unauth: HttpResult = await harness.request("/mcp/webhooks", {
        method: "GET",
      });
      expect(unauth.status).toBe(401);

      const readOnlyOAuth: ConnectedClient = await harness.connect({
        member: memberA,
        project: projectA,
        access: "read",
      });

      const listWithReadOAuth: HttpResult = await harness.request(
        "/mcp/webhooks",
        {
          method: "GET",
          headers: { Authorization: `Bearer ${readOnlyOAuth.accessToken}` },
        },
      );
      expect(listWithReadOAuth.status).toBe(200);
      expect(listWithReadOAuth.json).toEqual({ subscriptions: [], count: 0 });

      const createWithReadOAuth: HttpResult = await harness.request(
        "/mcp/webhooks",
        {
          method: "POST",
          headers: { Authorization: `Bearer ${readOnlyOAuth.accessToken}` },
          json: { url: "https://coding-agent.example.com/events" },
        },
      );
      expect(createWithReadOAuth.status).toBe(403);
      expect(createWithReadOAuth.headers.get("www-authenticate")).toContain(
        "insufficient_scope",
      );

      const deleteWithReadOAuth: HttpResult = await harness.request(
        "/mcp/webhooks/some-id",
        {
          method: "DELETE",
          headers: { Authorization: `Bearer ${readOnlyOAuth.accessToken}` },
        },
      );
      expect(deleteWithReadOAuth.status).toBe(403);

      // Read-only API key (CodeViewer) can list, cannot register or delete.
      const listWithReadKey: HttpResult = await harness.request(
        "/mcp/webhooks",
        {
          method: "GET",
          headers: { "x-api-key": API_KEY_READONLY },
        },
      );
      expect(listWithReadKey.status).toBe(200);

      const createWithReadKey: HttpResult = await harness.request(
        "/mcp/webhooks",
        {
          method: "POST",
          headers: { "x-api-key": API_KEY_READONLY },
          json: { url: "https://coding-agent.example.com/events" },
        },
      );
      expect(createWithReadKey.status).toBe(403);
    });

    it("refuses mutations when MCP_READ_ONLY=true or MCP_ALLOW_DESTRUCTIVE=false while keeping reads working", async () => {
      const resolveSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_WEBHOOK_TARGET);

      try {
        process.env["MCP_READ_ONLY"] = "true";

        const postRefused: HttpResult = await harness.request("/mcp/webhooks", {
          method: "POST",
          headers: { "x-api-key": API_KEY_A },
          json: { url: "https://coding-agent.example.com/events" },
        });
        expect(postRefused.status).toBe(403);
        expect(postRefused.json.error_description).toContain("MCP_READ_ONLY");

        const deleteRefused: HttpResult = await harness.request(
          "/mcp/webhooks/wh-1",
          {
            method: "DELETE",
            headers: { "x-api-key": API_KEY_A },
          },
        );
        expect(deleteRefused.status).toBe(403);
        expect(deleteRefused.json.error_description).toContain("MCP_READ_ONLY");

        const listAllowed: HttpResult = await harness.request("/mcp/webhooks", {
          method: "GET",
          headers: { "x-api-key": API_KEY_A },
        });
        expect(listAllowed.status).toBe(200);

        // MCP_ALLOW_DESTRUCTIVE=false permits POST but refuses DELETE.
        delete process.env["MCP_READ_ONLY"];
        process.env["MCP_ALLOW_DESTRUCTIVE"] = "false";

        const created: HttpResult = await harness.request("/mcp/webhooks", {
          method: "POST",
          headers: { "x-api-key": API_KEY_A },
          json: { url: "https://coding-agent.example.com/events" },
        });
        expect(created.status).toBe(201);

        const deleteBlocked: HttpResult = await harness.request(
          `/mcp/webhooks/${created.json.subscription.id}`,
          {
            method: "DELETE",
            headers: { "x-api-key": API_KEY_A },
          },
        );
        expect(deleteBlocked.status).toBe(403);
        expect(deleteBlocked.json.error_description).toContain(
          "MCP_ALLOW_DESTRUCTIVE",
        );
      } finally {
        resolveSpy.mockRestore();
      }
    });

    it("rejects SSRF webhook URLs (loopback, metadata, private IP, file scheme) with 400", async () => {
      for (const badUrl of [
        "http://127.0.0.1:9000/hook",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.42/hook",
        "http://192.168.1.5/hook",
        "file:///etc/passwd",
      ]) {
        const res: HttpResult = await harness.request("/mcp/webhooks", {
          method: "POST",
          headers: { "x-api-key": API_KEY_A },
          json: { url: badUrl },
        });

        expect(res.status).toBe(400);
      }
    });

    it("supports full CRUD lifecycle with strict tenant isolation and hides secrets on GET", async () => {
      const resolveSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_WEBHOOK_TARGET);

      try {
        const clientA: ConnectedClient = await harness.connect({
          member: memberA,
          project: projectA,
          access: "write",
        });
        const clientB: ConnectedClient = await harness.connect({
          member: memberB,
          project: projectB,
          access: "write",
        });

        const createRes: HttpResult = await harness.request("/mcp/webhooks", {
          method: "POST",
          headers: { Authorization: `Bearer ${clientA.accessToken}` },
          json: {
            url: "https://coding-agent.example.com/events",
            secret: FAKE_CUSTOM_SECRET,
            eventTypes: ["fix.regressed", "deploy.regressed"],
            serviceIds: [SERVICE_A],
          },
        });

        expect(createRes.status).toBe(201);
        expect(createRes.json.secret).toBe(FAKE_CUSTOM_SECRET);
        expect(createRes.json.subscription.projectId).toBe(
          projectA.id.toString(),
        );
        expect(createRes.json.subscription.hasSecret).toBe(true);
        expect(createRes.json.subscription.secret).toBeUndefined();

        const subId: string = createRes.json.subscription.id;

        // Project A lists its webhook without exposing the secret.
        const listA: HttpResult = await harness.request("/mcp/webhooks", {
          method: "GET",
          headers: { Authorization: `Bearer ${clientA.accessToken}` },
        });
        expect(listA.status).toBe(200);
        expect(listA.json.count).toBe(1);
        expect(listA.json.subscriptions[0].id).toBe(subId);
        expect(listA.json.subscriptions[0].secret).toBeUndefined();
        expect(listA.text).not.toContain(FAKE_CUSTOM_SECRET);

        // Project B sees zero webhooks and CANNOT delete Project A's webhook.
        const listB: HttpResult = await harness.request("/mcp/webhooks", {
          method: "GET",
          headers: { Authorization: `Bearer ${clientB.accessToken}` },
        });
        expect(listB.status).toBe(200);
        expect(listB.json.count).toBe(0);

        const crossDelete: HttpResult = await harness.request(
          `/mcp/webhooks/${subId}`,
          {
            method: "DELETE",
            headers: { Authorization: `Bearer ${clientB.accessToken}` },
          },
        );
        expect(crossDelete.status).toBe(404);

        // Project A deletes its own webhook cleanly.
        const deleteA: HttpResult = await harness.request(
          `/mcp/webhooks/${subId}`,
          {
            method: "DELETE",
            headers: { Authorization: `Bearer ${clientA.accessToken}` },
          },
        );
        expect(deleteA.status).toBe(200);
        expect(deleteA.json).toEqual({ deleted: true, id: subId });

        const deleteAgain: HttpResult = await harness.request(
          `/mcp/webhooks/${subId}`,
          {
            method: "DELETE",
            headers: { Authorization: `Bearer ${clientA.accessToken}` },
          },
        );
        expect(deleteAgain.status).toBe(404);
      } finally {
        resolveSpy.mockRestore();
      }
    });

    it("refuses API key below Growth plan cutoff with 402 Payment Required", async () => {
      const refusalSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(PlanCutoffCredentialAccess, "getRefusal")
        .mockResolvedValue(
          new PaymentRequiredException("API keys require the Growth plan."),
        );

      try {
        const res: HttpResult = await harness.request("/mcp/webhooks", {
          method: "GET",
          headers: { "x-api-key": API_KEY_A },
        });
        expect(res.status).toBe(402);
        expect(res.json.error).toBe("payment_required");
        expect(res.json.error_description).toContain("Growth plan");
      } finally {
        refusalSpy.mockRestore();
      }
    });
  });
});
