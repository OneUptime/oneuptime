import crypto from "crypto";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import {
  AgentEventWebhookSubscription,
  MCP_CLOSED_LOOP_EVENT_TYPES,
  McpClosedLoopEvent,
  McpClosedLoopEventSeverity,
  McpClosedLoopEventType,
  McpEventFilter,
  matchesMcpEventFilter,
  matchesWebhookSubscription,
  normalizeMcpEventSeverity,
  sanitizeEventForDelivery,
  validateMcpClosedLoopEvent,
  validateWebhookSubscriptionInput,
} from "../../../Types/Mcp/McpClosedLoopEvent";
import ObjectID from "../../../Types/ObjectID";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import { DashboardClientUrl } from "../../EnvironmentConfig";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import ValkeySubscriptions from "../../Infrastructure/ValkeySubscriptions";
import DataSourceEgressGuard, {
  AddressVerdict,
} from "../DataSource/EgressGuard";
import logger from "../Logger";
import SafeWebhookRequest, {
  WEBHOOK_MAX_RESPONSE_BYTES,
  WebhookTarget,
} from "../SafeWebhookRequest";

/*
 * CLOSED-LOOP EVENT BROADCASTER FOR MCP SSE STREAMS & AGENT EVENT WEBHOOKS.
 *
 * Bridges production-feedback producers (FixProductionVerifier,
 * CiFailureAutoRepair, DeployRegressionResponder, InsightTriageRunner) to:
 *   1. Authenticated, tenant-scoped SSE subscribers (`GET /mcp/events`) across
 *      all App replicas via ValkeySubscriptions pub/sub fan-out; and
 *   2. Signed outbound agent event webhooks (`POST /mcp/webhooks`) delivered
 *      through SafeWebhookRequest + DataSourceEgressGuard with HMAC-SHA256
 *      `X-OneUptime-Signature-256` signatures, delivery dedupe, and bounded
 *      retries.
 *
 * Every publish helper is best-effort and never throws so event fan-out can
 * never disrupt verification, CI repair, deploy regression response, or
 * insight triage loops.
 */

export const MCP_EVENTS_REDIS_CHANNEL: string =
  "oneuptime:mcp:closed-loop-events";
export const AGENT_WEBHOOK_STORE_NAMESPACE: string = "mcp-agent-event-webhooks";
export const AGENT_WEBHOOK_STORE_TTL_SECONDS: number = 90 * 24 * 60 * 60;
export const AGENT_WEBHOOK_DEDUPE_NAMESPACE: string =
  "mcp-agent-webhook-delivery";
export const AGENT_WEBHOOK_DEDUPE_TTL_SECONDS: number = 24 * 60 * 60;

export const AGENT_WEBHOOK_SIGNATURE_HEADER: string =
  "X-OneUptime-Signature-256";
export const AGENT_WEBHOOK_EVENT_HEADER: string = "X-OneUptime-Event";
export const AGENT_WEBHOOK_DELIVERY_HEADER: string = "X-OneUptime-Delivery";
export const AGENT_WEBHOOK_TIMESTAMP_HEADER: string = "X-OneUptime-Timestamp";
export const AGENT_WEBHOOK_USER_AGENT: string =
  "OneUptime-MCP-EventWebhook/1.0";

export const DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT: number = 25;
export const DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS: number = 1_000;
export const DEFAULT_MAX_SSE_QUEUE_PER_SUBSCRIBER: number = 100;
export const DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT: number = 20;

export const AGENT_WEBHOOK_REQUEST_TIMEOUT_MS: number = 10_000;
export const AGENT_WEBHOOK_MAX_ATTEMPTS: number = 3;
export const AGENT_WEBHOOK_RETRY_DELAYS_MS: ReadonlyArray<number> = [
  1_000, 4_000,
];

const MAX_IN_MEMORY_DEDUPE_KEYS: number = 10_000;
const LOCAL_INSTANCE_ID: string = ObjectID.generate().toString();

export interface AgentEventWebhookStore {
  listByProject(
    projectId: string,
  ): Promise<Array<AgentEventWebhookSubscription>>;
  saveForProject(
    projectId: string,
    subscriptions: Array<AgentEventWebhookSubscription>,
  ): Promise<void>;
  claimDeliveryDedupeKey(
    dedupeKey: string,
    ttlSeconds: number,
  ): Promise<boolean>;
}

export interface McpSseSubscriberRegistration {
  projectId: string;
  filter: McpEventFilter;
  /*
   * Invoked for each sanitized event matching this subscriber's project and
   * filter. Returning `false` signals downstream write backpressure and pauses
   * delivery into the subscriber's bounded queue until `resume()` is called.
   */
  onEvent: (event: McpClosedLoopEvent) => boolean | void;
  maxQueueSize?: number | undefined;
}

export interface McpSseSubscriberHandle {
  subscriberId: string;
  projectId: string;
  unsubscribe: () => void;
  resume: () => void;
  getDroppedCount: () => number;
  getQueuedCount: () => number;
}

export type McpSseSubscribeResult =
  | { accepted: true; handle: McpSseSubscriberHandle }
  | {
      accepted: false;
      reason: "project_limit_reached" | "global_limit_reached";
      message: string;
    };

export interface AgentWebhookDeliveryResult {
  subscriptionId: string;
  delivered: boolean;
  deduplicated: boolean;
  attempts: number;
  statusCode?: number | undefined;
  error?: string | undefined;
}

export interface McpEventPublishResult {
  eventId: string;
  localSubscribersNotified: number;
  publishedToRedis: boolean;
  webhooksDispatched: number;
  webhooksDelivered: number;
  webhookResults: Array<AgentWebhookDeliveryResult>;
}

interface SseSubscriberEntry {
  subscriberId: string;
  projectId: string;
  filter: McpEventFilter;
  onEvent: (event: McpClosedLoopEvent) => boolean | void;
  maxQueueSize: number;
  pendingQueue: Array<McpClosedLoopEvent>;
  isPaused: boolean;
  droppedCount: number;
  closed: boolean;
}

interface RedisEventEnvelope {
  originInstanceId: string;
  event: McpClosedLoopEvent;
}

interface BroadcasterLimits {
  maxSubscribersPerProject: number;
  maxTotalSubscribers: number;
  maxWebhooksPerProject: number;
}

export function isRetryableAgentWebhookStatus(statusCode: number): boolean {
  return statusCode === 408 || statusCode === 429 || statusCode >= 500;
}

export function signAgentWebhookPayload(data: {
  secret: string;
  body: string;
}): string {
  const digest: string = crypto
    .createHmac("sha256", data.secret)
    .update(data.body, "utf8")
    .digest("hex");

  return `sha256=${digest}`;
}

export function verifyAgentWebhookSignature(data: {
  secret: string;
  body: string;
  signatureHeader: string;
}): boolean {
  if (!data.secret || !data.signatureHeader) {
    return false;
  }

  const expected: string = signAgentWebhookPayload({
    secret: data.secret,
    body: data.body,
  });

  const expectedBuf: Buffer = Buffer.from(expected, "utf8");
  const actualBuf: Buffer = Buffer.from(data.signatureHeader.trim(), "utf8");

  if (expectedBuf.length !== actualBuf.length) {
    return false;
  }

  return crypto.timingSafeEqual(expectedBuf, actualBuf);
}

class DefaultAgentEventWebhookStore implements AgentEventWebhookStore {
  private readonly memorySubscriptions: Map<
    string,
    Array<AgentEventWebhookSubscription>
  > = new Map<string, Array<AgentEventWebhookSubscription>>();

  private readonly memoryDedupeExpiryMs: OldestKeyMap<string, number> =
    new OldestKeyMap<string, number>();

  public async listByProject(
    projectId: string,
  ): Promise<Array<AgentEventWebhookSubscription>> {
    const key: string = projectId.trim();
    if (!key) {
      return [];
    }

    if (Redis.isConnected()) {
      const raw: string | null = await GlobalCache.getString(
        AGENT_WEBHOOK_STORE_NAMESPACE,
        key,
      );

      if (!raw) {
        return [];
      }

      try {
        const parsed: unknown = JSON.parse(raw);
        if (!Array.isArray(parsed)) {
          return [];
        }
        return parsed.filter(isStoredWebhookSubscription);
      } catch {
        return [];
      }
    }

    const stored: Array<AgentEventWebhookSubscription> =
      this.memorySubscriptions.get(key) || [];
    return stored.map(cloneWebhookSubscription);
  }

  public async saveForProject(
    projectId: string,
    subscriptions: Array<AgentEventWebhookSubscription>,
  ): Promise<void> {
    const key: string = projectId.trim();
    if (!key) {
      return;
    }

    if (Redis.isConnected()) {
      if (subscriptions.length === 0) {
        await GlobalCache.deleteKey(AGENT_WEBHOOK_STORE_NAMESPACE, key);
        return;
      }

      await GlobalCache.setString(
        AGENT_WEBHOOK_STORE_NAMESPACE,
        key,
        JSON.stringify(subscriptions),
        { expiresInSeconds: AGENT_WEBHOOK_STORE_TTL_SECONDS },
      );
      return;
    }

    if (subscriptions.length === 0) {
      this.memorySubscriptions.delete(key);
      return;
    }

    this.memorySubscriptions.set(
      key,
      subscriptions.map(cloneWebhookSubscription),
    );
  }

  public async claimDeliveryDedupeKey(
    dedupeKey: string,
    ttlSeconds: number,
  ): Promise<boolean> {
    if (Redis.isConnected()) {
      return await GlobalCache.setStringIfNotExists(
        AGENT_WEBHOOK_DEDUPE_NAMESPACE,
        dedupeKey,
        "1",
        { expiresInSeconds: Math.max(1, ttlSeconds) },
      );
    }

    const nowMs: number = Date.now();
    const existingExpiry: number | undefined =
      this.memoryDedupeExpiryMs.get(dedupeKey);

    if (existingExpiry !== undefined && existingExpiry > nowMs) {
      return false;
    }

    if (this.memoryDedupeExpiryMs.size >= MAX_IN_MEMORY_DEDUPE_KEYS) {
      for (const [key, expiresAt] of this.memoryDedupeExpiryMs) {
        if (expiresAt <= nowMs) {
          this.memoryDedupeExpiryMs.delete(key);
        }
      }

      if (this.memoryDedupeExpiryMs.size >= MAX_IN_MEMORY_DEDUPE_KEYS) {
        const oldestKey: string | undefined =
          this.memoryDedupeExpiryMs.oldestKey();
        if (oldestKey !== undefined) {
          this.memoryDedupeExpiryMs.delete(oldestKey);
        }
      }
    }

    this.memoryDedupeExpiryMs.set(
      dedupeKey,
      nowMs + Math.max(1, ttlSeconds) * 1_000,
    );
    return true;
  }

  public clearMemory(): void {
    this.memorySubscriptions.clear();
    this.memoryDedupeExpiryMs.clear();
  }
}

function isStoredWebhookSubscription(
  value: unknown,
): value is AgentEventWebhookSubscription {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  return (
    typeof record["id"] === "string" &&
    typeof record["projectId"] === "string" &&
    typeof record["url"] === "string" &&
    typeof record["secret"] === "string" &&
    Array.isArray(record["eventTypes"]) &&
    typeof record["enabled"] === "boolean" &&
    typeof record["createdAt"] === "string"
  );
}

function cloneWebhookSubscription(
  sub: AgentEventWebhookSubscription,
): AgentEventWebhookSubscription {
  return {
    ...sub,
    eventTypes: [...sub.eventTypes],
    ...(sub.serviceIds ? { serviceIds: [...sub.serviceIds] } : {}),
    ...(sub.codeRepositoryIds
      ? { codeRepositoryIds: [...sub.codeRepositoryIds] }
      : {}),
  };
}

function normalizeProjectKey(projectId: string): string {
  return projectId.trim().toLowerCase();
}

function toIdString(value: ObjectID | string | undefined): string | undefined {
  if (value === undefined || value === null) {
    return undefined;
  }

  const text: string =
    typeof value === "string" ? value.trim() : value.toString().trim();

  return text || undefined;
}

function buildDashboardLink(path: string): string {
  try {
    const base: string = DashboardClientUrl.toString().replace(/\/+$/, "");
    return `${base}${path.startsWith("/") ? path : `/${path}`}`;
  } catch {
    return "";
  }
}

export default class McpEventBroadcaster {
  private static subscribersByProject: Map<
    string,
    Map<string, SseSubscriberEntry>
  > = new Map<string, Map<string, SseSubscriberEntry>>();

  private static totalSubscribers: number = 0;
  private static isSubscribedToRedis: boolean = false;
  private static redisSubscribePromise: Promise<void> | null = null;

  private static defaultStore: DefaultAgentEventWebhookStore =
    new DefaultAgentEventWebhookStore();
  private static storeOverride: AgentEventWebhookStore | null = null;

  private static limits: BroadcasterLimits = {
    maxSubscribersPerProject: DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT,
    maxTotalSubscribers: DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS,
    maxWebhooksPerProject: DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT,
  };

  private static readonly redisMessageHandler: (
    channel: string,
    message: string,
  ) => void = (channel: string, message: string): void => {
    if (channel !== MCP_EVENTS_REDIS_CHANNEL) {
      return;
    }

    McpEventBroadcaster.handleRedisMessage(message);
  };

  // Test seam for retry backoff waits.
  public static sleep(ms: number): Promise<void> {
    return new Promise((resolve: () => void): void => {
      setTimeout(resolve, ms);
    });
  }

  public static setWebhookStoreForTests(
    store: AgentEventWebhookStore | null,
  ): void {
    McpEventBroadcaster.storeOverride = store;
  }

  public static setLimitsForTests(
    overrides: Partial<BroadcasterLimits> | null,
  ): void {
    if (!overrides) {
      McpEventBroadcaster.limits = {
        maxSubscribersPerProject: DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT,
        maxTotalSubscribers: DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS,
        maxWebhooksPerProject: DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT,
      };
      return;
    }

    McpEventBroadcaster.limits = {
      ...McpEventBroadcaster.limits,
      ...overrides,
    };
  }

  public static resetForTests(): void {
    for (const projectMap of McpEventBroadcaster.subscribersByProject.values()) {
      for (const entry of projectMap.values()) {
        entry.closed = true;
        entry.pendingQueue = [];
      }
    }
    McpEventBroadcaster.subscribersByProject.clear();
    McpEventBroadcaster.totalSubscribers = 0;

    if (McpEventBroadcaster.isSubscribedToRedis) {
      McpEventBroadcaster.isSubscribedToRedis = false;
      void ValkeySubscriptions.unsubscribe(
        [MCP_EVENTS_REDIS_CHANNEL],
        McpEventBroadcaster.redisMessageHandler,
      ).catch((): void => {
        // Best-effort cleanup during test reset.
      });
    }

    McpEventBroadcaster.redisSubscribePromise = null;
    McpEventBroadcaster.storeOverride = null;
    McpEventBroadcaster.defaultStore.clearMemory();
    McpEventBroadcaster.setLimitsForTests(null);
  }

  private static getStore(): AgentEventWebhookStore {
    return (
      McpEventBroadcaster.storeOverride || McpEventBroadcaster.defaultStore
    );
  }

  public static getActiveSubscriberCount(projectId?: string): number {
    if (projectId !== undefined) {
      return (
        McpEventBroadcaster.subscribersByProject.get(
          normalizeProjectKey(projectId),
        )?.size || 0
      );
    }

    return McpEventBroadcaster.totalSubscribers;
  }

  /*
   * Register a tenant-scoped SSE subscriber with per-project and global caps
   * plus a bounded backpressure queue. Subscribes lazily to Valkey pub/sub for
   * multi-replica fan-out when Redis is connected.
   */
  public static registerSseSubscriber(
    registration: McpSseSubscriberRegistration,
  ): McpSseSubscribeResult {
    const projectKey: string = normalizeProjectKey(registration.projectId);

    if (
      McpEventBroadcaster.totalSubscribers >=
      McpEventBroadcaster.limits.maxTotalSubscribers
    ) {
      return {
        accepted: false,
        reason: "global_limit_reached",
        message:
          "Server MCP event stream capacity reached. Please retry shortly.",
      };
    }

    const existingProjectMap: Map<string, SseSubscriberEntry> | undefined =
      McpEventBroadcaster.subscribersByProject.get(projectKey);

    if (
      existingProjectMap &&
      existingProjectMap.size >=
        McpEventBroadcaster.limits.maxSubscribersPerProject
    ) {
      return {
        accepted: false,
        reason: "project_limit_reached",
        message: `Maximum active MCP event streams (${McpEventBroadcaster.limits.maxSubscribersPerProject}) reached for this project.`,
      };
    }

    const projectMap: Map<string, SseSubscriberEntry> =
      existingProjectMap || new Map<string, SseSubscriberEntry>();
    const subscriberId: string = ObjectID.generate().toString();
    const maxQueueSize: number = Math.max(
      1,
      registration.maxQueueSize ?? DEFAULT_MAX_SSE_QUEUE_PER_SUBSCRIBER,
    );

    const entry: SseSubscriberEntry = {
      subscriberId,
      projectId: registration.projectId.trim(),
      filter: registration.filter,
      onEvent: registration.onEvent,
      maxQueueSize,
      pendingQueue: [],
      isPaused: false,
      droppedCount: 0,
      closed: false,
    };

    projectMap.set(subscriberId, entry);
    McpEventBroadcaster.subscribersByProject.set(projectKey, projectMap);
    McpEventBroadcaster.totalSubscribers++;

    McpEventBroadcaster.ensureRedisSubscribed();

    const unsubscribe: () => void = (): void => {
      if (entry.closed) {
        return;
      }

      entry.closed = true;
      entry.pendingQueue = [];

      const currentMap: Map<string, SseSubscriberEntry> | undefined =
        McpEventBroadcaster.subscribersByProject.get(projectKey);

      if (currentMap && currentMap.delete(subscriberId)) {
        McpEventBroadcaster.totalSubscribers = Math.max(
          0,
          McpEventBroadcaster.totalSubscribers - 1,
        );

        if (currentMap.size === 0) {
          McpEventBroadcaster.subscribersByProject.delete(projectKey);
        }
      }

      if (McpEventBroadcaster.totalSubscribers === 0) {
        McpEventBroadcaster.teardownRedisSubscription();
      }
    };

    const resume: () => void = (): void => {
      if (entry.closed) {
        return;
      }

      entry.isPaused = false;

      while (entry.pendingQueue.length > 0 && !entry.closed) {
        const nextEvent: McpClosedLoopEvent | undefined =
          entry.pendingQueue.shift();

        if (!nextEvent) {
          break;
        }

        const accepted: boolean = McpEventBroadcaster.deliverEventToEntry(
          entry,
          nextEvent,
        );

        if (!accepted) {
          entry.isPaused = true;
          break;
        }
      }
    };

    return {
      accepted: true,
      handle: {
        subscriberId,
        projectId: entry.projectId,
        unsubscribe,
        resume,
        getDroppedCount: (): number => {
          return entry.droppedCount;
        },
        getQueuedCount: (): number => {
          return entry.pendingQueue.length;
        },
      },
    };
  }

  /*
   * Validate an agent event webhook URL against strict SSRF & egress rules
   * (blocking loopback, cloud metadata, link-local, RFC1918 private, CGNAT,
   * ULA, non-http/https schemes, and embedded credentials) and return the
   * pinned WebhookTarget.
   */
  public static async validateWebhookUrl(
    rawUrl: string,
  ): Promise<WebhookTarget> {
    const trimmed: string = (rawUrl || "").trim();

    if (!trimmed) {
      throw new BadDataException("Agent event webhook URL is required.");
    }

    let parsed: URL;
    try {
      parsed = new URL(trimmed);
    } catch {
      throw new BadDataException(
        "Agent event webhook URL must be a valid http or https URL.",
      );
    }

    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new BadDataException(
        "Agent event webhook URL must use http or https protocol.",
      );
    }

    if (parsed.username || parsed.password) {
      throw new BadDataException(
        "Agent event webhook URL must not contain embedded credentials.",
      );
    }

    // Strict policy: allowPrivateNetworkTargets omitted so private/loopback/metadata IPs are always blocked.
    const target: WebhookTarget = await SafeWebhookRequest.resolveTarget(
      trimmed,
      {
        targetLabel: "Agent event webhook URL",
      },
    );

    // Defense-in-depth verification through DataSourceEgressGuard on every resolved address.
    for (const resolved of target.addresses) {
      const verdict: AddressVerdict = DataSourceEgressGuard.checkAddress(
        resolved.address,
        { blockPrivateAddresses: true },
      );

      if (verdict.blocked) {
        throw new BadDataException(
          `Agent event webhook URL points to a blocked address (${verdict.reason || "forbidden address"}).`,
        );
      }
    }

    return target;
  }

  /*
   * Register a signed outbound agent event webhook subscription for a project.
   * Strictly scoped to `projectId`, validates URL against SSRF/egress rules,
   * enforces per-project subscription cap, and generates a 32-byte random
   * signing secret when not supplied.
   */
  public static async registerWebhookSubscription(data: {
    projectId: string;
    url: string;
    secret?: string | undefined;
    eventTypes?: Array<McpClosedLoopEventType> | undefined;
    serviceIds?: Array<string> | undefined;
    codeRepositoryIds?: Array<string> | undefined;
    enabled?: boolean | undefined;
  }): Promise<AgentEventWebhookSubscription> {
    const projectId: string = (data.projectId || "").trim();

    if (!projectId) {
      throw new BadDataException(
        "The webhook subscription names no project. Register it with the ID of the project whose events it receives.",
      );
    }

    const validation: ReturnType<typeof validateWebhookSubscriptionInput> =
      validateWebhookSubscriptionInput({
        url: data.url,
        ...(data.secret !== undefined ? { secret: data.secret } : {}),
        ...(data.eventTypes !== undefined
          ? { eventTypes: data.eventTypes }
          : {}),
        ...(data.serviceIds !== undefined
          ? { serviceIds: data.serviceIds }
          : {}),
        ...(data.codeRepositoryIds !== undefined
          ? { codeRepositoryIds: data.codeRepositoryIds }
          : {}),
        ...(data.enabled !== undefined ? { enabled: data.enabled } : {}),
      });

    if (!validation.valid) {
      throw new BadDataException(validation.error);
    }

    await McpEventBroadcaster.validateWebhookUrl(validation.data.url);

    const store: AgentEventWebhookStore = McpEventBroadcaster.getStore();
    const existing: Array<AgentEventWebhookSubscription> =
      await store.listByProject(projectId);

    if (existing.length >= McpEventBroadcaster.limits.maxWebhooksPerProject) {
      throw new BadDataException(
        `Maximum agent event webhook subscriptions (${McpEventBroadcaster.limits.maxWebhooksPerProject}) reached for this project.`,
      );
    }

    const secret: string =
      validation.data.secret || crypto.randomBytes(32).toString("hex");

    const subscription: AgentEventWebhookSubscription = {
      id: ObjectID.generate().toString(),
      projectId,
      url: validation.data.url,
      secret,
      eventTypes:
        validation.data.eventTypes.length > 0
          ? validation.data.eventTypes
          : [...MCP_CLOSED_LOOP_EVENT_TYPES],
      ...(validation.data.serviceIds
        ? { serviceIds: validation.data.serviceIds }
        : {}),
      ...(validation.data.codeRepositoryIds
        ? { codeRepositoryIds: validation.data.codeRepositoryIds }
        : {}),
      enabled: validation.data.enabled,
      createdAt: OneUptimeDate.getCurrentDate().toISOString(),
    };

    await store.saveForProject(projectId, [...existing, subscription]);

    return cloneWebhookSubscription(subscription);
  }

  public static async listWebhookSubscriptions(
    projectId: string,
  ): Promise<Array<AgentEventWebhookSubscription>> {
    const trimmedProjectId: string = (projectId || "").trim();

    if (!trimmedProjectId) {
      return [];
    }

    const subs: Array<AgentEventWebhookSubscription> =
      await McpEventBroadcaster.getStore().listByProject(trimmedProjectId);

    // Defensive tenant check even if a backing store returned unexpected rows.
    const projectKey: string = normalizeProjectKey(trimmedProjectId);
    return subs.filter((sub: AgentEventWebhookSubscription): boolean => {
      return normalizeProjectKey(sub.projectId) === projectKey;
    });
  }

  public static async deleteWebhookSubscription(data: {
    projectId: string;
    subscriptionId: string;
  }): Promise<boolean> {
    const projectId: string = (data.projectId || "").trim();
    const subscriptionId: string = (data.subscriptionId || "").trim();

    if (!projectId || !subscriptionId) {
      return false;
    }

    const store: AgentEventWebhookStore = McpEventBroadcaster.getStore();
    const existing: Array<AgentEventWebhookSubscription> =
      await store.listByProject(projectId);

    const remaining: Array<AgentEventWebhookSubscription> = existing.filter(
      (sub: AgentEventWebhookSubscription): boolean => {
        return sub.id !== subscriptionId;
      },
    );

    if (remaining.length === existing.length) {
      return false;
    }

    await store.saveForProject(projectId, remaining);
    return true;
  }

  /*
   * Publish a closed-loop event to local SSE subscribers, fan out to sibling
   * replicas via Redis pub/sub when connected, and dispatch signed outbound
   * agent event webhooks for matching subscriptions in the same project.
   *
   * Best-effort and never throws.
   */
  public static async publish(
    event: McpClosedLoopEvent,
  ): Promise<McpEventPublishResult> {
    const emptyResult: McpEventPublishResult = {
      eventId: event?.eventId || "",
      localSubscribersNotified: 0,
      publishedToRedis: false,
      webhooksDispatched: 0,
      webhooksDelivered: 0,
      webhookResults: [],
    };

    try {
      const validation: ReturnType<typeof validateMcpClosedLoopEvent> =
        validateMcpClosedLoopEvent(event);

      if (!validation.valid) {
        logger.debug(
          `McpEventBroadcaster: ignoring invalid event (${validation.errors.join("; ")}).`,
        );
        return emptyResult;
      }

      const sanitized: McpClosedLoopEvent = sanitizeEventForDelivery(
        validation.event,
      );

      const localSubscribersNotified: number =
        McpEventBroadcaster.dispatchToLocalSubscribers(sanitized);

      let publishedToRedis: boolean = false;
      const redisClient: ClientType | null = Redis.getClient();

      if (
        redisClient &&
        Redis.isConnected() &&
        typeof redisClient.publish === "function"
      ) {
        try {
          const envelope: RedisEventEnvelope = {
            originInstanceId: LOCAL_INSTANCE_ID,
            event: sanitized,
          };
          await redisClient.publish(
            MCP_EVENTS_REDIS_CHANNEL,
            JSON.stringify(envelope),
          );
          publishedToRedis = true;
        } catch (redisError) {
          logger.debug(
            `McpEventBroadcaster: Redis publish failed for event ${sanitized.eventId}: ${redisError}`,
          );
        }
      }

      const webhookResults: Array<AgentWebhookDeliveryResult> =
        await McpEventBroadcaster.dispatchWebhooks(sanitized);

      const webhooksDelivered: number = webhookResults.filter(
        (result: AgentWebhookDeliveryResult): boolean => {
          return result.delivered;
        },
      ).length;

      return {
        eventId: sanitized.eventId,
        localSubscribersNotified,
        publishedToRedis,
        webhooksDispatched: webhookResults.length,
        webhooksDelivered,
        webhookResults,
      };
    } catch (error) {
      logger.warn(
        `McpEventBroadcaster: unexpected error publishing event: ${error}`,
      );
      return emptyResult;
    }
  }

  /*
   * Non-blocking wrapper for responder hot paths. Fires `publish` in the
   * background and swallows any error.
   */
  public static publishInBackground(event: McpClosedLoopEvent): void {
    void McpEventBroadcaster.publish(event).catch((error: unknown): void => {
      logger.debug(
        `McpEventBroadcaster: background publish failed: ${error instanceof Error ? error.message : String(error)}`,
      );
    });
  }

  /*
   * Emit `fix.regressed` or `fix.verified` when FixProductionVerifier settles
   * a merged fix pull request's production verdict.
   */
  public static async publishFixVerdict(data: {
    projectId: ObjectID | string;
    status: FixProductionStatus.Regressed | FixProductionStatus.Verified;
    pullRequestRecordId?: ObjectID | string | undefined;
    pullRequestNumber?: number | undefined;
    pullRequestUrl?: string | undefined;
    aiRunId?: ObjectID | string | undefined;
    serviceId?: ObjectID | string | undefined;
    serviceName?: string | undefined;
    codeRepositoryId?: ObjectID | string | undefined;
    repositoryFullName?: string | undefined;
    summary: string;
    details?: Record<string, unknown> | undefined;
    deepLinkUrl?: string | undefined;
    isPrivateRecord?: boolean | undefined;
    eventId?: string | undefined;
  }): Promise<McpEventPublishResult> {
    const projectId: string = toIdString(data.projectId) || "";
    const type: McpClosedLoopEventType =
      data.status === FixProductionStatus.Regressed
        ? "fix.regressed"
        : "fix.verified";
    const severity: McpClosedLoopEventSeverity =
      data.status === FixProductionStatus.Regressed ? "high" : "info";
    const serviceId: string | undefined = toIdString(data.serviceId);
    const codeRepositoryId: string | undefined = toIdString(
      data.codeRepositoryId,
    );
    const pullRequestRecordId: string | undefined = toIdString(
      data.pullRequestRecordId,
    );
    const aiRunId: string | undefined = toIdString(data.aiRunId);

    const deepLinkUrl: string =
      data.deepLinkUrl ||
      (aiRunId && projectId
        ? buildDashboardLink(`/${projectId}/ai/runs/${aiRunId}`)
        : projectId
          ? buildDashboardLink(`/${projectId}/ai`)
          : "");

    return await McpEventBroadcaster.publish({
      eventId: data.eventId || ObjectID.generate().toString(),
      type,
      timestamp: OneUptimeDate.getCurrentDate().toISOString(),
      projectId,
      ...(serviceId ? { serviceId } : {}),
      ...(data.serviceName ? { serviceName: data.serviceName } : {}),
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
      ...(data.repositoryFullName
        ? { repositoryFullName: data.repositoryFullName }
        : {}),
      ...(data.pullRequestNumber !== undefined
        ? { pullRequestNumber: data.pullRequestNumber }
        : {}),
      ...(data.pullRequestUrl ? { pullRequestUrl: data.pullRequestUrl } : {}),
      severity,
      summary: data.summary,
      details: {
        productionStatus: data.status,
        ...(pullRequestRecordId ? { pullRequestRecordId } : {}),
        ...(aiRunId ? { aiRunId } : {}),
        ...(data.details || {}),
      },
      deepLinkUrl,
      isPrivateRecord: data.isPrivateRecord === true,
    });
  }

  /*
   * Emit `pr.ci_failed` when CiFailureAutoRepair observes failing CI checks
   * on an open pull request.
   */
  public static async publishCiFailure(data: {
    projectId: ObjectID | string;
    pullRequestNumber: number;
    pullRequestUrl?: string | undefined;
    pullRequestRecordId?: ObjectID | string | undefined;
    aiRunId?: ObjectID | string | undefined;
    serviceId?: ObjectID | string | undefined;
    serviceName?: string | undefined;
    codeRepositoryId?: ObjectID | string | undefined;
    repositoryFullName?: string | undefined;
    failingCheckNames?: Array<string> | undefined;
    headSha?: string | undefined;
    attemptNumber?: number | undefined;
    maxAttempts?: number | undefined;
    failureSummary?: string | undefined;
    deepLinkUrl?: string | undefined;
    isPrivateRecord?: boolean | undefined;
    eventId?: string | undefined;
  }): Promise<McpEventPublishResult> {
    const projectId: string = toIdString(data.projectId) || "";
    const serviceId: string | undefined = toIdString(data.serviceId);
    const codeRepositoryId: string | undefined = toIdString(
      data.codeRepositoryId,
    );
    const pullRequestRecordId: string | undefined = toIdString(
      data.pullRequestRecordId,
    );
    const aiRunId: string | undefined = toIdString(data.aiRunId);
    const failingChecks: Array<string> = (data.failingCheckNames || []).slice(
      0,
      10,
    );
    const repoLabel: string = data.repositoryFullName
      ? `${data.repositoryFullName}#${data.pullRequestNumber}`
      : `PR #${data.pullRequestNumber}`;
    const checksText: string =
      failingChecks.length > 0
        ? `: ${failingChecks.slice(0, 5).join(", ")}`
        : "";
    const severity: McpClosedLoopEventSeverity =
      data.attemptNumber !== undefined &&
      data.maxAttempts !== undefined &&
      data.attemptNumber >= data.maxAttempts
        ? "high"
        : "medium";

    const deepLinkUrl: string =
      data.deepLinkUrl ||
      (aiRunId && projectId
        ? buildDashboardLink(`/${projectId}/ai/runs/${aiRunId}`)
        : data.pullRequestUrl ||
          (projectId ? buildDashboardLink(`/${projectId}/ai`) : ""));

    return await McpEventBroadcaster.publish({
      eventId: data.eventId || ObjectID.generate().toString(),
      type: "pr.ci_failed",
      timestamp: OneUptimeDate.getCurrentDate().toISOString(),
      projectId,
      ...(serviceId ? { serviceId } : {}),
      ...(data.serviceName ? { serviceName: data.serviceName } : {}),
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
      ...(data.repositoryFullName
        ? { repositoryFullName: data.repositoryFullName }
        : {}),
      pullRequestNumber: data.pullRequestNumber,
      ...(data.pullRequestUrl ? { pullRequestUrl: data.pullRequestUrl } : {}),
      severity,
      summary: `CI checks failed on ${repoLabel}${checksText}`,
      details: {
        ...(pullRequestRecordId ? { pullRequestRecordId } : {}),
        ...(aiRunId ? { aiRunId } : {}),
        ...(data.headSha ? { headSha: data.headSha } : {}),
        ...(data.attemptNumber !== undefined
          ? { attemptNumber: data.attemptNumber }
          : {}),
        ...(data.maxAttempts !== undefined
          ? { maxAttempts: data.maxAttempts }
          : {}),
        ...(failingChecks.length > 0
          ? { failingCheckNames: failingChecks }
          : {}),
        ...(data.failureSummary ? { failureSummary: data.failureSummary } : {}),
      },
      deepLinkUrl,
      isPrivateRecord: data.isPrivateRecord === true,
    });
  }

  /*
   * Emit `deploy.regressed` when DeployRegressionResponder processes a
   * post-deploy regression insight.
   */
  public static async publishDeployRegression(data: {
    projectId: ObjectID | string;
    insightId: ObjectID | string;
    changeId?: string | undefined;
    serviceId?: ObjectID | string | undefined;
    serviceName?: string | undefined;
    codeRepositoryId?: ObjectID | string | undefined;
    repositoryFullName?: string | undefined;
    pullRequestNumber?: number | undefined;
    pullRequestUrl?: string | undefined;
    severity?: string | undefined;
    title?: string | undefined;
    reasons?: Array<string> | undefined;
    commitSha?: string | undefined;
    version?: string | undefined;
    previousVersion?: string | undefined;
    environment?: string | undefined;
    deepLinkUrl?: string | undefined;
    isPrivateRecord?: boolean | undefined;
    eventId?: string | undefined;
  }): Promise<McpEventPublishResult> {
    const projectId: string = toIdString(data.projectId) || "";
    const insightId: string = toIdString(data.insightId) || "";
    const serviceId: string | undefined = toIdString(data.serviceId);
    const codeRepositoryId: string | undefined = toIdString(
      data.codeRepositoryId,
    );
    const severity: McpClosedLoopEventSeverity =
      normalizeMcpEventSeverity(data.severity) || "high";
    const serviceLabel: string = data.serviceName || "Service";
    const summary: string =
      data.title ||
      `Deploy regression detected on ${serviceLabel}${data.version ? ` (${data.version})` : ""}`;
    const deepLinkUrl: string =
      data.deepLinkUrl ||
      (projectId && insightId
        ? buildDashboardLink(`/${projectId}/ai/insights/${insightId}`)
        : "");

    return await McpEventBroadcaster.publish({
      eventId: data.eventId || ObjectID.generate().toString(),
      type: "deploy.regressed",
      timestamp: OneUptimeDate.getCurrentDate().toISOString(),
      projectId,
      ...(serviceId ? { serviceId } : {}),
      ...(data.serviceName ? { serviceName: data.serviceName } : {}),
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
      ...(data.repositoryFullName
        ? { repositoryFullName: data.repositoryFullName }
        : {}),
      ...(data.pullRequestNumber !== undefined
        ? { pullRequestNumber: data.pullRequestNumber }
        : {}),
      ...(data.pullRequestUrl ? { pullRequestUrl: data.pullRequestUrl } : {}),
      severity,
      summary,
      details: {
        insightId,
        ...(data.changeId ? { changeId: data.changeId } : {}),
        ...(data.commitSha ? { commitSha: data.commitSha } : {}),
        ...(data.version ? { version: data.version } : {}),
        ...(data.previousVersion
          ? { previousVersion: data.previousVersion }
          : {}),
        ...(data.environment ? { environment: data.environment } : {}),
        ...(data.reasons && data.reasons.length > 0
          ? { reasons: data.reasons.slice(0, 10) }
          : {}),
      },
      deepLinkUrl,
      isPrivateRecord: data.isPrivateRecord === true,
    });
  }

  /*
   * Emit `insight.code_fault` when AI triage classifies a production insight
   * as a code fault.
   */
  public static async publishCodeFaultInsight(data: {
    projectId: ObjectID | string;
    insightId: ObjectID | string;
    insightType?: string | undefined;
    severity?: string | undefined;
    serviceId?: ObjectID | string | undefined;
    serviceName?: string | undefined;
    codeRepositoryId?: ObjectID | string | undefined;
    repositoryFullName?: string | undefined;
    title?: string | undefined;
    summary?: string | undefined;
    telemetryExceptionId?: ObjectID | string | undefined;
    traceId?: string | undefined;
    occurrenceCount?: number | undefined;
    deepLinkUrl?: string | undefined;
    isPrivateRecord?: boolean | undefined;
    eventId?: string | undefined;
  }): Promise<McpEventPublishResult> {
    const projectId: string = toIdString(data.projectId) || "";
    const insightId: string = toIdString(data.insightId) || "";
    const serviceId: string | undefined = toIdString(data.serviceId);
    const codeRepositoryId: string | undefined = toIdString(
      data.codeRepositoryId,
    );
    const telemetryExceptionId: string | undefined = toIdString(
      data.telemetryExceptionId,
    );
    const severity: McpClosedLoopEventSeverity =
      normalizeMcpEventSeverity(data.severity) || "medium";
    const summary: string =
      data.summary ||
      data.title ||
      `Code-fault AI insight detected${data.serviceName ? ` on ${data.serviceName}` : ""}`;
    const deepLinkUrl: string =
      data.deepLinkUrl ||
      (projectId && insightId
        ? buildDashboardLink(`/${projectId}/ai/insights/${insightId}`)
        : "");

    return await McpEventBroadcaster.publish({
      eventId: data.eventId || ObjectID.generate().toString(),
      type: "insight.code_fault",
      timestamp: OneUptimeDate.getCurrentDate().toISOString(),
      projectId,
      ...(serviceId ? { serviceId } : {}),
      ...(data.serviceName ? { serviceName: data.serviceName } : {}),
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
      ...(data.repositoryFullName
        ? { repositoryFullName: data.repositoryFullName }
        : {}),
      severity,
      summary,
      details: {
        insightId,
        classification: "code-fault",
        ...(data.insightType ? { insightType: data.insightType } : {}),
        ...(telemetryExceptionId ? { telemetryExceptionId } : {}),
        ...(data.traceId ? { traceId: data.traceId } : {}),
        ...(data.occurrenceCount !== undefined
          ? { occurrenceCount: data.occurrenceCount }
          : {}),
      },
      deepLinkUrl,
      isPrivateRecord: data.isPrivateRecord === true,
    });
  }

  private static dispatchToLocalSubscribers(event: McpClosedLoopEvent): number {
    const projectKey: string = normalizeProjectKey(event.projectId);
    const projectMap: Map<string, SseSubscriberEntry> | undefined =
      McpEventBroadcaster.subscribersByProject.get(projectKey);

    if (!projectMap || projectMap.size === 0) {
      return 0;
    }

    let notified: number = 0;

    for (const entry of Array.from(projectMap.values())) {
      if (entry.closed) {
        continue;
      }

      // Strict tenant double-check.
      if (normalizeProjectKey(entry.projectId) !== projectKey) {
        continue;
      }

      if (!matchesMcpEventFilter(event, entry.filter)) {
        continue;
      }

      if (entry.isPaused) {
        if (entry.pendingQueue.length >= entry.maxQueueSize) {
          entry.pendingQueue.shift();
          entry.droppedCount++;
        }
        entry.pendingQueue.push(event);
        notified++;
        continue;
      }

      const accepted: boolean = McpEventBroadcaster.deliverEventToEntry(
        entry,
        event,
      );

      if (!accepted) {
        entry.isPaused = true;
      }

      notified++;
    }

    return notified;
  }

  private static deliverEventToEntry(
    entry: SseSubscriberEntry,
    event: McpClosedLoopEvent,
  ): boolean {
    try {
      const result: boolean | void = entry.onEvent(event);
      return result !== false;
    } catch (error) {
      logger.debug(
        `McpEventBroadcaster: SSE subscriber ${entry.subscriberId} callback failed: ${error}`,
      );
      return true;
    }
  }

  private static ensureRedisSubscribed(): void {
    const client: ClientType | null = Redis.getClient();

    if (
      McpEventBroadcaster.isSubscribedToRedis ||
      McpEventBroadcaster.redisSubscribePromise ||
      !Redis.isConnected() ||
      !client ||
      typeof client.duplicate !== "function"
    ) {
      return;
    }

    McpEventBroadcaster.redisSubscribePromise = ValkeySubscriptions.subscribe(
      [MCP_EVENTS_REDIS_CHANNEL],
      McpEventBroadcaster.redisMessageHandler,
    )
      .then((): void => {
        McpEventBroadcaster.isSubscribedToRedis = true;
      })
      .catch((error: unknown): void => {
        logger.debug(
          `McpEventBroadcaster: Valkey pub/sub unavailable, continuing with local fan-out only: ${error}`,
        );
      })
      .finally((): void => {
        McpEventBroadcaster.redisSubscribePromise = null;
      });
  }

  private static teardownRedisSubscription(): void {
    if (!McpEventBroadcaster.isSubscribedToRedis) {
      return;
    }

    McpEventBroadcaster.isSubscribedToRedis = false;

    void ValkeySubscriptions.unsubscribe(
      [MCP_EVENTS_REDIS_CHANNEL],
      McpEventBroadcaster.redisMessageHandler,
    ).catch((error: unknown): void => {
      logger.debug(
        `McpEventBroadcaster: error unsubscribing from Valkey channel: ${error}`,
      );
    });
  }

  private static handleRedisMessage(message: string): void {
    try {
      const parsed: unknown = JSON.parse(message);

      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        return;
      }

      const envelope: Partial<RedisEventEnvelope> =
        parsed as Partial<RedisEventEnvelope>;

      // Already delivered synchronously to local subscribers on the origin pod.
      if (envelope.originInstanceId === LOCAL_INSTANCE_ID) {
        return;
      }

      const validation: ReturnType<typeof validateMcpClosedLoopEvent> =
        validateMcpClosedLoopEvent(envelope.event);

      if (!validation.valid) {
        return;
      }

      const sanitized: McpClosedLoopEvent = sanitizeEventForDelivery(
        validation.event,
      );

      McpEventBroadcaster.dispatchToLocalSubscribers(sanitized);
    } catch (error) {
      logger.debug(
        `McpEventBroadcaster: failed to parse Valkey event message: ${error}`,
      );
    }
  }

  private static async dispatchWebhooks(
    event: McpClosedLoopEvent,
  ): Promise<Array<AgentWebhookDeliveryResult>> {
    const store: AgentEventWebhookStore = McpEventBroadcaster.getStore();
    let subscriptions: Array<AgentEventWebhookSubscription> = [];

    try {
      subscriptions = await store.listByProject(event.projectId);
    } catch (error) {
      logger.debug(
        `McpEventBroadcaster: failed to read webhook subscriptions for project ${event.projectId}: ${error}`,
      );
      return [];
    }

    const matching: Array<AgentEventWebhookSubscription> = subscriptions.filter(
      (sub: AgentEventWebhookSubscription): boolean => {
        return matchesWebhookSubscription(event, sub);
      },
    );

    if (matching.length === 0) {
      return [];
    }

    const results: Array<AgentWebhookDeliveryResult> = [];

    for (const subscription of matching) {
      const result: AgentWebhookDeliveryResult =
        await McpEventBroadcaster.deliverWebhookToSubscription({
          event,
          subscription,
          store,
        });
      results.push(result);
    }

    return results;
  }

  private static async deliverWebhookToSubscription(data: {
    event: McpClosedLoopEvent;
    subscription: AgentEventWebhookSubscription;
    store: AgentEventWebhookStore;
  }): Promise<AgentWebhookDeliveryResult> {
    const { event, subscription, store } = data;
    const dedupeKey: string = `${subscription.id}:${event.eventId}`;

    try {
      const claimed: boolean = await store.claimDeliveryDedupeKey(
        dedupeKey,
        AGENT_WEBHOOK_DEDUPE_TTL_SECONDS,
      );

      if (!claimed) {
        return {
          subscriptionId: subscription.id,
          delivered: false,
          deduplicated: true,
          attempts: 0,
        };
      }
    } catch (dedupeError) {
      logger.debug(
        `McpEventBroadcaster: dedupe check failed for ${subscription.id}, proceeding best-effort: ${dedupeError}`,
      );
    }

    let target: WebhookTarget;
    try {
      target = await McpEventBroadcaster.validateWebhookUrl(subscription.url);
    } catch (error) {
      const message: string =
        error instanceof Error ? error.message : String(error);
      logger.warn(
        `McpEventBroadcaster: refused outbound webhook ${subscription.id} for project ${event.projectId} by SSRF/egress guard: ${message}`,
      );
      return {
        subscriptionId: subscription.id,
        delivered: false,
        deduplicated: false,
        attempts: 0,
        error: message,
      };
    }

    const payload: JSONObject = event as unknown as JSONObject;
    const rawBody: string = JSON.stringify(payload);
    const signature: string = signAgentWebhookPayload({
      secret: subscription.secret,
      body: rawBody,
    });

    const headers: Record<string, string> = {
      "Content-Type": "application/json",
      "User-Agent": AGENT_WEBHOOK_USER_AGENT,
      [AGENT_WEBHOOK_EVENT_HEADER]: event.type,
      [AGENT_WEBHOOK_DELIVERY_HEADER]: event.eventId,
      [AGENT_WEBHOOK_TIMESTAMP_HEADER]: event.timestamp,
      [AGENT_WEBHOOK_SIGNATURE_HEADER]: signature,
    };

    let attempts: number = 0;
    let lastStatusCode: number | undefined = undefined;
    let lastError: string | undefined = undefined;

    while (attempts < AGENT_WEBHOOK_MAX_ATTEMPTS) {
      if (attempts > 0) {
        await McpEventBroadcaster.sleep(
          AGENT_WEBHOOK_RETRY_DELAYS_MS[attempts - 1] || 0,
        );
      }

      attempts++;

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await SafeWebhookRequest.send<JSONObject>(target, {
            data: payload,
            headers,
            timeout: AGENT_WEBHOOK_REQUEST_TIMEOUT_MS,
            maxContentLength: WEBHOOK_MAX_RESPONSE_BYTES,
          });

        const statusCode: number = response.statusCode || 0;
        lastStatusCode = statusCode || undefined;

        if (
          !(response instanceof HTTPErrorResponse) &&
          statusCode >= 200 &&
          statusCode < 300
        ) {
          return {
            subscriptionId: subscription.id,
            delivered: true,
            deduplicated: false,
            attempts,
            statusCode,
          };
        }

        lastError = `HTTP ${statusCode}`;

        if (statusCode && !isRetryableAgentWebhookStatus(statusCode)) {
          break;
        }
      } catch (err) {
        lastError = err instanceof Error ? err.message : String(err);
      }
    }

    logger.warn(
      `McpEventBroadcaster: failed to deliver event ${event.eventId} to webhook ${subscription.id} after ${attempts} attempt(s): ${lastError || "unknown error"}`,
    );

    return {
      subscriptionId: subscription.id,
      delivered: false,
      deduplicated: false,
      attempts,
      ...(lastStatusCode !== undefined ? { statusCode: lastStatusCode } : {}),
      ...(lastError ? { error: lastError } : {}),
    };
  }
}
