import crypto from "crypto";
import BadDataException from "Common/Types/Exception/BadDataException";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import { collectSecretStrings } from "Common/Types/CallAndSMS/ProviderSecretMerge";
import OutboundFetch, {
  OutboundProxyRefusal,
} from "Common/Server/Utils/OutboundFetch";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";

/*
 * SHARED HTTP TRANSPORT FOR SMS AND VOICE PROVIDERS.
 *
 * - Public cloud providers (AWS, Telnyx, Vonage, Plivo, Azure ACS, Sinch) use
 *   mode = "public", routing through OutboundFetch.fetch (honoring HTTPS_PROXY,
 *   HTTP_PROXY, ALL_PROXY, and NO_PROXY with CIDR support).
 * - Customer-supplied/air-gapped endpoints (HTTP Template, SMSEagle, Teltonika,
 *   SIP Voice Gateway) use mode = "private", routing through SafeWebhookRequest
 *   with DNS pinning and allowPrivateNetworkTargets: true.
 *
 * Includes per-config concurrency gating, retry with Retry-After / exponential
 * backoff on transient failures (408/429/5xx/network), and secret scrubbing.
 */

const DEFAULT_TIMEOUT_MS: number = 30_000;
const DEFAULT_MAX_ATTEMPTS: number = 3;
const MAX_RETRY_WAIT_MS: number = 15_000;
const DEFAULT_MAX_IN_FLIGHT: number = 10;
const MAX_ERROR_BODY_LENGTH: number = 500;

export type ProviderHttpMode = "public" | "private";

export interface ProviderHttpRequest {
  providerName: string;
  mode: ProviderHttpMode;
  url: string;
  method: "GET" | "POST" | "PUT" | "DELETE";
  headers?: Record<string, string> | undefined;
  body?: string | undefined;
  timeoutMs?: number | undefined;
  maxAttempts?: number | undefined;
  slotKey?: string | undefined;
  secretsToScrub?: Array<string> | undefined;
  tls?:
    | {
        ca?: string | undefined;
        rejectUnauthorized?: boolean | undefined;
      }
    | undefined;
}

export interface ProviderHttpResponse {
  status: number;
  headers: Record<string, string>;
  bodyText: string;
  attempts: number;
}

export class ProviderHttpError extends BadDataException {
  public readonly statusCode?: number | undefined;
  public readonly responseBody?: string | undefined;
  public readonly isRetryable: boolean;
  public readonly retryAfterSeconds?: number | undefined;
  public readonly providerCode?: string | undefined;

  public constructor(
    message: string,
    options?: {
      statusCode?: number | undefined;
      responseBody?: string | undefined;
      isRetryable?: boolean | undefined;
      retryAfterSeconds?: number | undefined;
      providerCode?: string | undefined;
    },
  ) {
    super(message);
    this.statusCode = options?.statusCode;
    this.responseBody = options?.responseBody;
    this.isRetryable = Boolean(options?.isRetryable);
    this.retryAfterSeconds = options?.retryAfterSeconds;
    this.providerCode = options?.providerCode;
  }
}

interface SlotState {
  inFlight: number;
  waiters: Array<() => void>;
}

const slotStates: Map<string, SlotState> = new Map();

function sleep(ms: number): Promise<void> {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function parseRetryAfterSeconds(
  headerValue: string | undefined,
): number | null {
  if (!headerValue) {
    return null;
  }

  const trimmed: string = headerValue.trim();

  if (!trimmed) {
    return null;
  }

  const asSeconds: number = Number(trimmed);

  if (Number.isFinite(asSeconds) && asSeconds >= 0) {
    return asSeconds;
  }

  const parsedDate: number = Date.parse(trimmed);

  if (!Number.isNaN(parsedDate)) {
    const deltaSeconds: number = Math.ceil((parsedDate - Date.now()) / 1000);
    return Math.max(0, deltaSeconds);
  }

  return null;
}

function isRetryableStatus(status: number): boolean {
  return status === 408 || status === 429 || (status >= 500 && status <= 599);
}

export default class ProviderHttpClient {
  public static scrub(text: string, secrets?: Array<string>): string {
    let cleaned: string = (text || "").replace(/\s+/g, " ").trim();

    if (secrets && secrets.length > 0) {
      const sorted: Array<string> = [...secrets]
        .filter((s: string) => {
          return typeof s === "string" && s.length >= 4;
        })
        .sort((a: string, b: string) => {
          return b.length - a.length;
        });

      for (const secret of sorted) {
        cleaned = cleaned.split(secret).join("[redacted]");
      }
    }

    if (cleaned.length > MAX_ERROR_BODY_LENGTH) {
      return `${cleaned.slice(0, MAX_ERROR_BODY_LENGTH)}...`;
    }

    return cleaned;
  }

  public static buildSlotKey(providerName: string, identifier: string): string {
    return crypto
      .createHash("sha256")
      .update(`${providerName}:${identifier}`)
      .digest("hex");
  }

  public static async withSlot<T>(
    slotKey: string,
    fn: () => Promise<T>,
    maxInFlight: number = DEFAULT_MAX_IN_FLIGHT,
  ): Promise<T> {
    let state: SlotState | undefined = slotStates.get(slotKey);

    if (!state) {
      state = { inFlight: 0, waiters: [] };
      slotStates.set(slotKey, state);
    }

    if (state.inFlight >= maxInFlight) {
      await new Promise<void>((resolve: () => void) => {
        state!.waiters.push(resolve);
      });
    }

    state.inFlight++;

    try {
      return await fn();
    } finally {
      state.inFlight--;
      const nextWaiter: (() => void) | undefined = state.waiters.shift();

      if (nextWaiter) {
        nextWaiter();
      } else if (state.inFlight === 0) {
        slotStates.delete(slotKey);
      }
    }
  }

  public static async request(
    req: ProviderHttpRequest,
  ): Promise<ProviderHttpResponse> {
    const run: () => Promise<ProviderHttpResponse> =
      async (): Promise<ProviderHttpResponse> => {
        return await ProviderHttpClient.requestWithRetries(req);
      };

    if (req.slotKey) {
      return await ProviderHttpClient.withSlot(req.slotKey, run);
    }

    return await run();
  }

  private static async requestWithRetries(
    req: ProviderHttpRequest,
  ): Promise<ProviderHttpResponse> {
    const maxAttempts: number = Math.max(
      1,
      req.maxAttempts || DEFAULT_MAX_ATTEMPTS,
    );
    const timeoutMs: number = req.timeoutMs || DEFAULT_TIMEOUT_MS;
    const secrets: Array<string> = req.secretsToScrub || [];
    let lastError: Error | null = null;

    for (let attempt: number = 1; attempt <= maxAttempts; attempt++) {
      try {
        const res: {
          status: number;
          headers: Record<string, string>;
          bodyText: string;
        } =
          req.mode === "private"
            ? await ProviderHttpClient.executePrivate(req, timeoutMs)
            : await ProviderHttpClient.executePublic(req, timeoutMs);

        if (isRetryableStatus(res.status) && attempt < maxAttempts) {
          const retryAfter: number | null = parseRetryAfterSeconds(
            res.headers["retry-after"],
          );
          const waitMs: number = retryAfter
            ? Math.min(Math.max(retryAfter * 1000, 250), MAX_RETRY_WAIT_MS)
            : Math.min(
                Math.pow(2, attempt - 1) * 500 +
                  Math.floor(Math.random() * 250),
                MAX_RETRY_WAIT_MS,
              );
          await sleep(waitMs);
          continue;
        }

        return {
          status: res.status,
          headers: res.headers,
          bodyText: res.bodyText,
          attempts: attempt,
        };
      } catch (err: unknown) {
        if (err instanceof OutboundProxyRefusal) {
          lastError = new ProviderHttpError(
            `${req.providerName}: ${ProviderHttpClient.scrub(err.message, secrets)}`,
            {
              statusCode: err.statusCode,
              isRetryable: err.isRetryable,
            },
          );

          if (err.isRetryable && attempt < maxAttempts) {
            await sleep(
              Math.min(Math.pow(2, attempt - 1) * 500, MAX_RETRY_WAIT_MS),
            );
            continue;
          }

          throw lastError;
        }

        const errMessage: string =
          err instanceof Error ? err.message : String(err);
        const scrubbed: string = ProviderHttpClient.scrub(errMessage, secrets);
        const isRetryable: boolean =
          !(err instanceof BadDataException) ||
          (err instanceof ProviderHttpError && err.isRetryable);

        lastError = new ProviderHttpError(
          `${req.providerName}: request failed (${scrubbed}).`,
          {
            isRetryable,
          },
        );

        if (isRetryable && attempt < maxAttempts) {
          await sleep(
            Math.min(Math.pow(2, attempt - 1) * 500, MAX_RETRY_WAIT_MS),
          );
          continue;
        }

        throw lastError;
      }
    }

    throw (
      lastError || new ProviderHttpError(`${req.providerName}: request failed.`)
    );
  }

  private static async executePublic(
    req: ProviderHttpRequest,
    timeoutMs: number,
  ): Promise<{
    status: number;
    headers: Record<string, string>;
    bodyText: string;
  }> {
    const controller: AbortController = new AbortController();
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      controller.abort();
    }, timeoutMs);

    try {
      const fetchInit: globalThis.RequestInit = {
        method: req.method,
        signal: controller.signal,
      };

      if (req.headers) {
        fetchInit.headers = req.headers;
      }

      if (req.method !== "GET" && req.body !== undefined) {
        fetchInit.body = req.body;
      }

      const response: globalThis.Response = await OutboundFetch.fetch(
        req.url,
        fetchInit,
        req.tls ? { tls: req.tls } : undefined,
      );

      const headers: Record<string, string> = {};
      response.headers.forEach((value: string, key: string) => {
        headers[key.toLowerCase()] = value;
      });
      const bodyText: string = await response.text();

      return {
        status: response.status,
        headers,
        bodyText,
      };
    } finally {
      clearTimeout(timer);
    }
  }

  private static async executePrivate(
    req: ProviderHttpRequest,
    timeoutMs: number,
  ): Promise<{
    status: number;
    headers: Record<string, string>;
    bodyText: string;
  }> {
    const target: WebhookTarget = await SafeWebhookRequest.resolveTarget(
      req.url,
      {
        allowPrivateNetworkTargets: true,
      },
    );

    const methodMap: Record<ProviderHttpRequest["method"], HTTPMethod> = {
      GET: HTTPMethod.GET,
      POST: HTTPMethod.POST,
      PUT: HTTPMethod.PUT,
      DELETE: HTTPMethod.DELETE,
    };

    const data: Buffer | undefined =
      req.method === "GET" || req.body === undefined
        ? undefined
        : Buffer.from(req.body, "utf8");

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await SafeWebhookRequest.send<JSONObject>(target, {
        method: methodMap[req.method],
        headers: req.headers || {},
        data,
        timeout: timeoutMs,
        tls: req.tls,
      });

    const headers: Record<string, string> = {};

    if (response.headers) {
      for (const [k, v] of Object.entries(response.headers)) {
        if (typeof v === "string") {
          headers[k.toLowerCase()] = v;
        }
      }
    }

    let bodyText: string = "";

    if (
      response.isText &&
      response.data &&
      typeof (response.data as JSONObject)["data"] === "string"
    ) {
      bodyText = (response.data as JSONObject)["data"] as string;
    } else if (typeof response.data === "string") {
      bodyText = response.data;
    } else if (response.data !== undefined && response.data !== null) {
      bodyText = JSON.stringify(response.data);
    }

    return {
      status: response.statusCode,
      headers,
      bodyText,
    };
  }

  public static collectSecrets(secrets: unknown): Array<string> {
    return collectSecretStrings(secrets);
  }
}
