import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import dns from "dns";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import { JSONObject } from "../../../../Types/JSON";
import {
  AgentEventWebhookSubscription,
  McpClosedLoopEvent,
  MCP_EVENT_REDACTED_PLACEHOLDER,
} from "../../../../Types/Mcp/McpClosedLoopEvent";
import ObjectID from "../../../../Types/ObjectID";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import ValkeySubscriptions, {
  ChannelHandler,
} from "../../../../Server/Infrastructure/ValkeySubscriptions";
import logger from "../../../../Server/Utils/Logger";
import McpEventBroadcaster, {
  AGENT_WEBHOOK_DELIVERY_HEADER,
  AGENT_WEBHOOK_EVENT_HEADER,
  AGENT_WEBHOOK_MAX_ATTEMPTS,
  AGENT_WEBHOOK_SIGNATURE_HEADER,
  AGENT_WEBHOOK_STORE_NAMESPACE,
  AGENT_WEBHOOK_STORE_TTL_SECONDS,
  AGENT_WEBHOOK_TIMESTAMP_HEADER,
  MCP_EVENTS_REDIS_CHANNEL,
  McpEventPublishResult,
  McpSseSubscribeResult,
  signAgentWebhookPayload,
  verifyAgentWebhookSignature,
} from "../../../../Server/Utils/Mcp/McpEventBroadcaster";
import SafeWebhookRequest, {
  WebhookSendOptions,
  WebhookTarget,
} from "../../../../Server/Utils/SafeWebhookRequest";

const PROJECT_A: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_B: string = "22222222-2222-4222-8222-222222222222";
const SERVICE_1: string = "33333333-3333-4333-8333-333333333333";
const REPO_1: string = "44444444-4444-4444-8444-444444444444";

const FAKE_WEBHOOK_SECRET: string = [
  "agent",
  "webhook",
  "hmac",
  "secret",
  "0123456789abcdef",
].join("_");
const FAKE_GITHUB_TOKEN: string = ["ghp", "1234567890abcdef1234567890"].join(
  "_",
);

function makeEvent(
  overrides: Partial<McpClosedLoopEvent> = {},
): McpClosedLoopEvent {
  return {
    eventId: "evt-100",
    type: "fix.regressed",
    timestamp: "2026-12-07T15:30:00.000Z",
    projectId: PROJECT_A,
    serviceId: SERVICE_1,
    serviceName: "checkout-api",
    codeRepositoryId: REPO_1,
    repositoryFullName: "acme/checkout",
    pullRequestNumber: 77,
    pullRequestUrl: "https://github.com/acme/checkout/pull/77",
    severity: "high",
    summary: "Fix PR #77 regressed in production.",
    details: {
      pullRequestRecordId: "pr-77",
      productionStatus: "Regressed",
    },
    deepLinkUrl: `https://app.example.com/${PROJECT_A}/ai/runs/run-77`,
    isPrivateRecord: false,
    ...overrides,
  };
}

describe("McpEventBroadcaster", () => {
  beforeEach(() => {
    McpEventBroadcaster.resetForTests();
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    jest.spyOn(logger, "info").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(McpEventBroadcaster, "sleep").mockResolvedValue(undefined);
  });

  afterEach(() => {
    McpEventBroadcaster.resetForTests();
    jest.restoreAllMocks();
  });

  describe("SSE subscriber registry, tenant isolation, caps, and backpressure", () => {
    it("enforces strict tenant isolation and filter matching", async () => {
      const receivedA: Array<McpClosedLoopEvent> = [];
      const receivedB: Array<McpClosedLoopEvent> = [];
      const receivedFilteredA: Array<McpClosedLoopEvent> = [];

      const subA: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (event: McpClosedLoopEvent): void => {
            receivedA.push(event);
          },
        });
      const subB: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_B,
          filter: {},
          onEvent: (event: McpClosedLoopEvent): void => {
            receivedB.push(event);
          },
        });
      const subFilteredA: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {
            eventTypes: ["deploy.regressed"],
            serviceIds: [SERVICE_1],
          },
          onEvent: (event: McpClosedLoopEvent): void => {
            receivedFilteredA.push(event);
          },
        });

      expect(subA.accepted && subB.accepted && subFilteredA.accepted).toBe(
        true,
      );

      await McpEventBroadcaster.publish(
        makeEvent({ eventId: "evt-a1", projectId: PROJECT_A }),
      );
      await McpEventBroadcaster.publish(
        makeEvent({
          eventId: "evt-a2",
          projectId: PROJECT_A,
          type: "deploy.regressed",
        }),
      );
      await McpEventBroadcaster.publish(
        makeEvent({ eventId: "evt-b1", projectId: PROJECT_B }),
      );

      expect(
        receivedA.map((e: McpClosedLoopEvent): string => {
          return e.eventId;
        }),
      ).toEqual(["evt-a1", "evt-a2"]);
      expect(
        receivedB.map((e: McpClosedLoopEvent): string => {
          return e.eventId;
        }),
      ).toEqual(["evt-b1"]);
      expect(
        receivedFilteredA.map((e: McpClosedLoopEvent): string => {
          return e.eventId;
        }),
      ).toEqual(["evt-a2"]);
    });

    it("enforces per-project and global subscriber caps and frees slots on idempotent unsubscribe", () => {
      McpEventBroadcaster.setLimitsForTests({
        maxSubscribersPerProject: 2,
        maxTotalSubscribers: 3,
      });

      const s1: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (): void => {},
        });
      const s2: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (): void => {},
        });
      const s3: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (): void => {},
        });

      expect(s1.accepted).toBe(true);
      expect(s2.accepted).toBe(true);
      expect(s3.accepted).toBe(false);
      if (!s3.accepted) {
        expect(s3.reason).toBe("project_limit_reached");
      }

      const sb1: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_B,
          filter: {},
          onEvent: (): void => {},
        });
      const sb2: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_B,
          filter: {},
          onEvent: (): void => {},
        });

      expect(sb1.accepted).toBe(true);
      expect(sb2.accepted).toBe(false);
      if (!sb2.accepted) {
        expect(sb2.reason).toBe("global_limit_reached");
      }

      expect(McpEventBroadcaster.getActiveSubscriberCount(PROJECT_A)).toBe(2);
      expect(McpEventBroadcaster.getActiveSubscriberCount()).toBe(3);

      if (s1.accepted) {
        s1.handle.unsubscribe();
        // Calling unsubscribe twice is idempotent and must not double-decrement.
        s1.handle.unsubscribe();
      }

      expect(McpEventBroadcaster.getActiveSubscriberCount(PROJECT_A)).toBe(1);
      expect(McpEventBroadcaster.getActiveSubscriberCount()).toBe(2);

      const s4: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (): void => {},
        });
      expect(s4.accepted).toBe(true);
    });

    it("buffers up to maxQueueSize under backpressure, drops oldest when full, and drains FIFO on resume", async () => {
      const delivered: Array<string> = [];
      let pauseWriting: boolean = true;

      const sub: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          maxQueueSize: 2,
          onEvent: (event: McpClosedLoopEvent): boolean => {
            delivered.push(event.eventId);
            return !pauseWriting;
          },
        });

      expect(sub.accepted).toBe(true);
      if (!sub.accepted) {
        return;
      }

      // First event triggers backpressure (returns false) and pauses delivery.
      await McpEventBroadcaster.publish(makeEvent({ eventId: "evt-1" }));
      // Next three events enter the size-2 queue; evt-2 gets dropped.
      await McpEventBroadcaster.publish(makeEvent({ eventId: "evt-2" }));
      await McpEventBroadcaster.publish(makeEvent({ eventId: "evt-3" }));
      await McpEventBroadcaster.publish(makeEvent({ eventId: "evt-4" }));

      expect(delivered).toEqual(["evt-1"]);
      expect(sub.handle.getQueuedCount()).toBe(2);
      expect(sub.handle.getDroppedCount()).toBe(1);

      pauseWriting = false;
      sub.handle.resume();

      expect(delivered).toEqual(["evt-1", "evt-3", "evt-4"]);
      expect(sub.handle.getQueuedCount()).toBe(0);
    });

    it("fans out via Valkey pub/sub across replicas while avoiding echo duplication", async () => {
      let subscribedHandler: ChannelHandler | null = null;
      const publishedPayloads: Array<{ channel: string; message: string }> = [];

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        duplicate: jest.fn(),
        publish: jest.fn(
          async (channel: string, message: string): Promise<number> => {
            publishedPayloads.push({ channel, message });
            return 1;
          },
        ),
      } as never);
      jest
        .spyOn(ValkeySubscriptions, "subscribe")
        .mockImplementation(
          async (
            _channels: Array<string>,
            handler: ChannelHandler,
          ): Promise<void> => {
            subscribedHandler = handler;
          },
        );
      jest.spyOn(ValkeySubscriptions, "unsubscribe").mockResolvedValue();
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);

      const received: Array<string> = [];
      const sub: McpSseSubscribeResult =
        McpEventBroadcaster.registerSseSubscriber({
          projectId: PROJECT_A,
          filter: {},
          onEvent: (event: McpClosedLoopEvent): void => {
            received.push(event.eventId);
          },
        });
      expect(sub.accepted).toBe(true);

      const publishResult: McpEventPublishResult =
        await McpEventBroadcaster.publish(makeEvent({ eventId: "evt-local" }));

      expect(publishResult.localSubscribersNotified).toBe(1);
      expect(publishResult.publishedToRedis).toBe(true);
      expect(publishedPayloads).toHaveLength(1);
      expect(publishedPayloads[0]!.channel).toBe(MCP_EVENTS_REDIS_CHANNEL);

      // Replaying our own origin envelope must NOT duplicate delivery.
      expect(subscribedHandler).not.toBeNull();
      subscribedHandler!(
        MCP_EVENTS_REDIS_CHANNEL,
        publishedPayloads[0]!.message,
      );
      expect(received).toEqual(["evt-local"]);

      // A message originating from another replica IS delivered to matching local subscribers.
      subscribedHandler!(
        MCP_EVENTS_REDIS_CHANNEL,
        JSON.stringify({
          originInstanceId: "remote-replica-99",
          event: makeEvent({ eventId: "evt-remote" }),
        }),
      );
      expect(received).toEqual(["evt-local", "evt-remote"]);
    });

    it("applies private-record redaction and secret scrubbing before notifying SSE subscribers", async () => {
      const received: Array<McpClosedLoopEvent> = [];
      McpEventBroadcaster.registerSseSubscriber({
        projectId: PROJECT_A,
        filter: {},
        onEvent: (event: McpClosedLoopEvent): void => {
          received.push(event);
        },
      });

      await McpEventBroadcaster.publish(
        makeEvent({
          eventId: "evt-priv",
          isPrivateRecord: true,
          summary: `Private leak ${FAKE_GITHUB_TOKEN}`,
          details: {
            insightId: "ins-private-1",
            stackTrace: "Error: secret stack line",
          },
        }),
      );

      expect(received).toHaveLength(1);
      expect(received[0]!.isPrivateRecord).toBe(true);
      expect(received[0]!.summary).not.toContain(FAKE_GITHUB_TOKEN);
      expect(received[0]!.summary).toContain("View details in OneUptime");
      expect(received[0]!.details).toEqual({
        redacted: true,
        insightId: "ins-private-1",
      });
    });
  });

  describe("SSRF / egress protection on agent webhook URLs", () => {
    it.each([
      ["loopback IPv4", "http://127.0.0.1:8080/hook"],
      ["localhost", "http://localhost:3000/hook"],
      ["loopback IPv6", "http://[::1]:8080/hook"],
      ["AWS metadata IPv4", "http://169.254.169.254/latest/meta-data/"],
      ["GCP metadata host", "http://metadata.google.internal/computeMetadata"],
      ["Alibaba metadata IP", "http://100.100.100.200/latest/meta-data/"],
      ["RFC1918 10/8", "http://10.0.0.5/hook"],
      ["RFC1918 172.16/12", "http://172.16.0.10/hook"],
      ["RFC1918 192.168/16", "http://192.168.1.25/hook"],
      ["IPv6 unique-local", "http://[fd00::1]/hook"],
      ["file scheme", "file:///etc/passwd"],
      ["ftp scheme", "ftp://hooks.example.com/hook"],
      ["embedded credentials", "https://user:pass@hooks.example.com/hook"],
    ])(
      "blocks %s (%s) on registration",
      async (_label: string, url: string) => {
        await expect(
          McpEventBroadcaster.registerWebhookSubscription({
            projectId: PROJECT_A,
            url,
          }),
        ).rejects.toThrow();
      },
    );

    it("blocks hostnames whose DNS resolves to a private or loopback IP", async () => {
      jest
        .spyOn(dns.promises, "lookup")
        .mockResolvedValue([{ address: "10.20.30.40", family: 4 }] as never);

      await expect(
        McpEventBroadcaster.registerWebhookSubscription({
          projectId: PROJECT_A,
          url: "https://internal-rebind.example.com/hook",
        }),
      ).rejects.toThrow();
    });
  });

  describe("HMAC-SHA256 signing, delivery dedupe, retries, and tenant isolation", () => {
    const PUBLIC_TARGET: WebhookTarget = {
      url: new URL("https://agent.example.com/oneuptime-hook"),
      addresses: [{ address: "93.184.216.34", family: 4 }],
    };

    it("verifies HMAC-SHA256 signatures in constant time and rejects tampering", () => {
      const body: string = JSON.stringify({ eventId: "evt-1", ok: true });
      const sig: string = signAgentWebhookPayload({
        secret: FAKE_WEBHOOK_SECRET,
        body,
      });

      expect(sig.startsWith("sha256=")).toBe(true);
      expect(
        verifyAgentWebhookSignature({
          secret: FAKE_WEBHOOK_SECRET,
          body,
          signatureHeader: sig,
        }),
      ).toBe(true);
      expect(
        verifyAgentWebhookSignature({
          secret: FAKE_WEBHOOK_SECRET,
          body: `${body} `,
          signatureHeader: sig,
        }),
      ).toBe(false);
      expect(
        verifyAgentWebhookSignature({
          secret: `${FAKE_WEBHOOK_SECRET}_wrong`,
          body,
          signatureHeader: sig,
        }),
      ).toBe(false);
      expect(
        verifyAgentWebhookSignature({
          secret: FAKE_WEBHOOK_SECRET,
          body,
          signatureHeader: "sha256=short",
        }),
      ).toBe(false);
    });

    it("delivers signed, scrubbed webhook payloads strictly to matching tenant subscriptions with dedupe", async () => {
      jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_TARGET);

      const sentRequests: Array<{
        target: WebhookTarget;
        data: JSONObject;
        headers: Record<string, string>;
      }> = [];

      jest
        .spyOn(SafeWebhookRequest, "send")
        .mockImplementation(
          async (
            target: WebhookTarget,
            options?: WebhookSendOptions | undefined,
          ): Promise<HTTPResponse<JSONObject>> => {
            sentRequests.push({
              target,
              data: options?.data as JSONObject,
              headers: (options?.headers || {}) as Record<string, string>,
            });
            return new HTTPResponse<JSONObject>(200, { ok: true }, {});
          },
        );

      const subA: AgentEventWebhookSubscription =
        await McpEventBroadcaster.registerWebhookSubscription({
          projectId: PROJECT_A,
          url: "https://agent.example.com/oneuptime-hook",
          secret: FAKE_WEBHOOK_SECRET,
          eventTypes: ["fix.regressed"],
          serviceIds: [SERVICE_1],
        });

      // Another project's webhook must NEVER receive Project A's event.
      await McpEventBroadcaster.registerWebhookSubscription({
        projectId: PROJECT_B,
        url: "https://agent.example.com/oneuptime-hook",
        secret: `${FAKE_WEBHOOK_SECRET}_b`,
        eventTypes: ["fix.regressed"],
        serviceIds: [SERVICE_1],
      });

      const event: McpClosedLoopEvent = makeEvent({
        eventId: "evt-signed-1",
        projectId: PROJECT_A,
        summary: `Regression observed while calling API with ${FAKE_GITHUB_TOKEN}`,
      });

      const firstPublish: McpEventPublishResult =
        await McpEventBroadcaster.publish(event);

      expect(firstPublish.webhooksDispatched).toBe(1);
      expect(firstPublish.webhooksDelivered).toBe(1);
      expect(sentRequests).toHaveLength(1);

      const delivered: {
        target: WebhookTarget;
        data: JSONObject;
        headers: Record<string, string>;
      } = sentRequests[0]!;

      const rawBody: string = JSON.stringify(delivered.data);
      expect(rawBody).not.toContain(FAKE_GITHUB_TOKEN);
      expect(rawBody).toContain(MCP_EVENT_REDACTED_PLACEHOLDER);
      expect(delivered.headers[AGENT_WEBHOOK_EVENT_HEADER]).toBe(
        "fix.regressed",
      );
      expect(delivered.headers[AGENT_WEBHOOK_DELIVERY_HEADER]).toBe(
        "evt-signed-1",
      );
      expect(delivered.headers[AGENT_WEBHOOK_TIMESTAMP_HEADER]).toBe(
        event.timestamp,
      );
      expect(
        verifyAgentWebhookSignature({
          secret: FAKE_WEBHOOK_SECRET,
          body: rawBody,
          signatureHeader: delivered.headers[AGENT_WEBHOOK_SIGNATURE_HEADER]!,
        }),
      ).toBe(true);

      // Publishing the exact same eventId again deduplicates delivery!
      const secondPublish: McpEventPublishResult =
        await McpEventBroadcaster.publish(event);

      expect(secondPublish.webhooksDispatched).toBe(1);
      expect(secondPublish.webhooksDelivered).toBe(0);
      expect(secondPublish.webhookResults[0]?.deduplicated).toBe(true);
      expect(sentRequests).toHaveLength(1);

      // Cross-tenant listing and delete are isolated.
      expect(
        await McpEventBroadcaster.listWebhookSubscriptions(PROJECT_A),
      ).toHaveLength(1);
      expect(
        await McpEventBroadcaster.deleteWebhookSubscription({
          projectId: PROJECT_B,
          subscriptionId: subA.id,
        }),
      ).toBe(false);
      expect(
        await McpEventBroadcaster.deleteWebhookSubscription({
          projectId: PROJECT_A,
          subscriptionId: subA.id,
        }),
      ).toBe(true);
      expect(
        await McpEventBroadcaster.listWebhookSubscriptions(PROJECT_A),
      ).toHaveLength(0);
    });

    it("retries bounded attempts on 5xx/429/network errors and never retries non-retryable 4xx", async () => {
      jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_TARGET);

      await McpEventBroadcaster.registerWebhookSubscription({
        projectId: PROJECT_A,
        url: "https://agent.example.com/oneuptime-hook",
        secret: FAKE_WEBHOOK_SECRET,
        eventTypes: ["fix.regressed"],
      });

      // Attempt 1 -> 503, Attempt 2 -> 200.
      const sendSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(SafeWebhookRequest, "send")
        .mockResolvedValueOnce(
          new HTTPErrorResponse(503, { error: "unavailable" }, {}),
        )
        .mockResolvedValueOnce(new HTTPResponse<JSONObject>(200, {}, {}));

      const retryOk: McpEventPublishResult = await McpEventBroadcaster.publish(
        makeEvent({ eventId: "evt-retry-ok" }),
      );
      expect(retryOk.webhooksDelivered).toBe(1);
      expect(retryOk.webhookResults[0]?.attempts).toBe(2);
      expect(sendSpy).toHaveBeenCalledTimes(2);

      // Non-retryable 400 -> stops after 1 attempt.
      sendSpy.mockReset();
      sendSpy.mockResolvedValue(
        new HTTPErrorResponse(400, { error: "bad payload" }, {}),
      );

      const nonRetryable: McpEventPublishResult =
        await McpEventBroadcaster.publish(
          makeEvent({ eventId: "evt-no-retry" }),
        );
      expect(nonRetryable.webhooksDelivered).toBe(0);
      expect(nonRetryable.webhookResults[0]?.attempts).toBe(1);
      expect(nonRetryable.webhookResults[0]?.statusCode).toBe(400);
      expect(sendSpy).toHaveBeenCalledTimes(1);

      // Persistent network failure -> capped at AGENT_WEBHOOK_MAX_ATTEMPTS and never throws.
      sendSpy.mockReset();
      sendSpy.mockRejectedValue(new Error("ECONNRESET"));

      const exhausted: McpEventPublishResult =
        await McpEventBroadcaster.publish(
          makeEvent({ eventId: "evt-exhausted" }),
        );
      expect(exhausted.webhooksDelivered).toBe(0);
      expect(exhausted.webhookResults[0]?.attempts).toBe(
        AGENT_WEBHOOK_MAX_ATTEMPTS,
      );
      expect(exhausted.webhookResults[0]?.error).toContain("ECONNRESET");
      expect(sendSpy).toHaveBeenCalledTimes(AGENT_WEBHOOK_MAX_ATTEMPTS);
    });

    it("persists webhook subscriptions into GlobalCache with explicit TTL when Redis is connected", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_TARGET);

      const cacheMap: Map<string, string> = new Map<string, string>();
      const setSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
            value: string,
          ): Promise<void> => {
            cacheMap.set(`${namespace}:${key}`, value);
          },
        );
      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (namespace: string, key: string): Promise<string | null> => {
            return cacheMap.get(`${namespace}:${key}`) || null;
          },
        );

      const created: AgentEventWebhookSubscription =
        await McpEventBroadcaster.registerWebhookSubscription({
          projectId: PROJECT_A,
          url: "https://agent.example.com/oneuptime-hook",
        });

      expect(created.secret.length).toBe(64);
      expect(setSpy).toHaveBeenCalledWith(
        AGENT_WEBHOOK_STORE_NAMESPACE,
        PROJECT_A,
        expect.any(String),
        { expiresInSeconds: AGENT_WEBHOOK_STORE_TTL_SECONDS },
      );

      const listed: Array<AgentEventWebhookSubscription> =
        await McpEventBroadcaster.listWebhookSubscriptions(PROJECT_A);
      expect(listed).toHaveLength(1);
      expect(listed[0]?.id).toBe(created.id);
    });

    it("enforces per-project webhook subscription cap", async () => {
      McpEventBroadcaster.setLimitsForTests({ maxWebhooksPerProject: 2 });
      jest
        .spyOn(SafeWebhookRequest, "resolveTarget")
        .mockResolvedValue(PUBLIC_TARGET);

      await McpEventBroadcaster.registerWebhookSubscription({
        projectId: PROJECT_A,
        url: "https://agent.example.com/hook-1",
      });
      await McpEventBroadcaster.registerWebhookSubscription({
        projectId: PROJECT_A,
        url: "https://agent.example.com/hook-2",
      });

      await expect(
        McpEventBroadcaster.registerWebhookSubscription({
          projectId: PROJECT_A,
          url: "https://agent.example.com/hook-3",
        }),
      ).rejects.toThrow(/Maximum agent event webhook subscriptions/);
    });
  });

  describe("domain publish helpers", () => {
    it("emits structured events for fix verdict, CI failure, deploy regression, and code-fault insight", async () => {
      const events: Array<McpClosedLoopEvent> = [];
      McpEventBroadcaster.registerSseSubscriber({
        projectId: PROJECT_A,
        filter: {},
        onEvent: (event: McpClosedLoopEvent): void => {
          events.push(event);
        },
      });

      await McpEventBroadcaster.publishFixVerdict({
        projectId: new ObjectID(PROJECT_A),
        status: FixProductionStatus.Regressed,
        pullRequestNumber: 12,
        serviceId: new ObjectID(SERVICE_1),
        serviceName: "checkout",
        summary: "Exception recurred after deploy",
      });

      await McpEventBroadcaster.publishFixVerdict({
        projectId: PROJECT_A,
        status: FixProductionStatus.Verified,
        pullRequestNumber: 13,
        summary: "Exception resolved in production",
      });

      await McpEventBroadcaster.publishCiFailure({
        projectId: PROJECT_A,
        pullRequestNumber: 14,
        codeRepositoryId: REPO_1,
        repositoryFullName: "acme/checkout",
        failingCheckNames: ["unit-tests", "lint"],
        attemptNumber: 2,
        maxAttempts: 2,
      });

      await McpEventBroadcaster.publishDeployRegression({
        projectId: PROJECT_A,
        insightId: ObjectID.generate(),
        changeId: "chg-1",
        serviceId: SERVICE_1,
        serviceName: "checkout",
        severity: "High",
        reasons: ["Error rate jumped 5x"],
      });

      await McpEventBroadcaster.publishCodeFaultInsight({
        projectId: PROJECT_A,
        insightId: ObjectID.generate(),
        insightType: "NewException",
        severity: "High",
        serviceId: SERVICE_1,
        serviceName: "checkout",
        title: "NullPointerException in OrderService",
      });

      expect(
        events.map((e: McpClosedLoopEvent): string => {
          return e.type;
        }),
      ).toEqual([
        "fix.regressed",
        "fix.verified",
        "pr.ci_failed",
        "deploy.regressed",
        "insight.code_fault",
      ]);

      expect(events[0]!.severity).toBe("high");
      expect(events[1]!.severity).toBe("info");
      expect(events[2]!.severity).toBe("high");
      expect(events[2]!.pullRequestNumber).toBe(14);
      expect(events[3]!.severity).toBe("high");
      expect(events[4]!.details["classification"]).toBe("code-fault");
    });
  });
});
