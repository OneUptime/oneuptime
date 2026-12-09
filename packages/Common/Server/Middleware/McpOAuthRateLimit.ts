import { createHash } from "crypto";
import Redis, { ClientType } from "../Infrastructure/Redis";
import resolveTrustedClientIp, { ClientIpRequestLike } from "../Utils/ClientIp";
import ClientRateLimitCounter, {
  ClientRateLimitRefusal,
  FixedRateLimitCounterSpec,
} from "../Utils/RateLimit/ClientRateLimitCounter";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import logger from "../Utils/Logger";
import { parseIntEnvVar } from "../EnvironmentConfig";

/*
 * Rate limiting for the MCP authorization server's endpoints
 * (/mcp/oauth/...).
 *
 * All of them answer callers nobody has identified yet, and each can be made
 * to do something on request: registration writes a row, authorization can
 * trigger an outbound fetch of a client metadata document, the token and
 * revocation endpoints look a secret up, the consent endpoints read a
 * member's projects. None of the secrets involved can be guessed - they are
 * 256 bits - so this is load control, not the thing standing between an
 * attacker and a token.
 *
 * One fixed-window counter per bucket per client address, the shape the
 * on-call calendar feed limiter uses - and for an IPv6 client one for its
 * /64 as well, with room for ten addresses (ClientRateLimitCounter), since
 * one host can send from every address of its /64. The budgets are fixed
 * rather than configurable: they are sized so that no real client comes
 * near them even with a whole office behind one address (a connected client
 * exchanges a token about once an hour), and an operator who has to tune
 * them has a problem a number will not fix.
 */

export enum McpOAuthRateLimitBucket {
  // Opening the consent flow. May fetch a client metadata document.
  Authorize = "authorize",

  // Code exchange and refresh.
  Token = "token",

  // Dynamic client registration: an anonymous database write.
  Register = "register",

  Revoke = "revoke",

  // The consent screen's own calls, made with a member's session.
  Consent = "consent",

  /*
   * JSON-RPC requests on POST /mcp (per IP and per presented API key / Bearer
   * token hash). Fails open if Redis is unavailable so a cache blip never
   * disrupts connected MCP clients.
   */
  McpRequest = "mcp-request",
}

export enum McpOAuthRateLimitOutcome {
  Allowed = "allowed",
  RateLimited = "rate-limited",

  /* Redis is unreachable, so no limit can be honoured either way. */
  CounterUnavailable = "counter-unavailable",
}

export interface McpOAuthRateLimitDecision {
  outcome: McpOAuthRateLimitOutcome;
  retryAfterSeconds?: number | undefined;

  /* True only on the request that first crossed the line in this window. */
  isFirstRejectionInWindow?: boolean | undefined;

  /*
   * The client's IPv6 /64 when the addresses of that /64 together went over
   * the limit, rather than the client's own address. For logs.
   */
  ipv6Network64?: string | undefined;
}

interface BucketConfig {
  windowSeconds: number;
  limit: number;

  /*
   * Optional secondary fixed counter keyed on the SHA-256 hash of the
   * presented API key / Bearer token (used by POST /mcp so a single leaked or
   * runaway credential is bounded independently of client IP rotation).
   */
  perKeyLimit?: number | undefined;

  /*
   * What to do when Redis cannot be reached. Registration is the one
   * endpoint that writes for an anonymous caller, so without a counter it is
   * refused rather than left unbounded. Everything else is let through: a
   * Redis blip must not sign every connected client out.
   */
  failClosed: boolean;
}

/*
 * A whole number of at least 1, or the default: said in the log and on the
 * Health page when it is not one, rather than read as parseInt reads 15m,
 * as 15 (#12876).
 */
const parsePositiveIntFromEnv: (envKey: string, fallback: number) => number = (
  envKey: string,
  fallback: number,
): number => {
  return parseIntEnvVar(envKey, fallback);
};

const WINDOW_SECONDS: number = 15 * 60;

const BUCKET_CONFIG: Record<McpOAuthRateLimitBucket, BucketConfig> = {
  [McpOAuthRateLimitBucket.Authorize]: {
    windowSeconds: WINDOW_SECONDS,
    limit: 300,
    failClosed: false,
  },
  [McpOAuthRateLimitBucket.Token]: {
    windowSeconds: WINDOW_SECONDS,
    limit: 1200,
    failClosed: false,
  },
  [McpOAuthRateLimitBucket.Register]: {
    windowSeconds: WINDOW_SECONDS,
    limit: 60,
    failClosed: true,
  },
  [McpOAuthRateLimitBucket.Revoke]: {
    windowSeconds: WINDOW_SECONDS,
    limit: 600,
    failClosed: false,
  },
  [McpOAuthRateLimitBucket.Consent]: {
    windowSeconds: WINDOW_SECONDS,
    limit: 600,
    failClosed: false,
  },
  [McpOAuthRateLimitBucket.McpRequest]: {
    windowSeconds: parsePositiveIntFromEnv(
      "MCP_REQUEST_RATE_LIMIT_WINDOW_SECONDS",
      WINDOW_SECONDS,
    ),
    limit: parsePositiveIntFromEnv(
      "MCP_REQUEST_RATE_LIMIT_PER_IP_PER_WINDOW",
      3000,
    ),
    perKeyLimit: parsePositiveIntFromEnv(
      "MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW",
      1500,
    ),
    failClosed: false,
  },
};

const KEY_PREFIX: string = "mcpoauth:rl:";

/*
 * Counter keys outlive their window by one full window, so a request landing
 * on a boundary cannot read a key that was reclaimed mid-window.
 */
const TTL_MULTIPLIER: number = 2;

/* Bounds a Redis key built from a caller-influenced address. */
const MAX_KEY_SEGMENT_LENGTH: number = 64;

/* How often the "counter unavailable" condition may be logged. */
const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: number = 60 * 1000;

export type McpOAuthRateLimitRejectionHandler = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  statusCode: number;
  retryAfterSeconds?: number | undefined;
}) => void;

export default class McpOAuthRateLimit {
  private static counterUnavailableLastLoggedAt: number = 0;

  public static getLimit(bucket: McpOAuthRateLimitBucket): number {
    return BUCKET_CONFIG[bucket].limit;
  }

  public static getPerKeyLimit(
    bucket: McpOAuthRateLimitBucket,
  ): number | undefined {
    return BUCKET_CONFIG[bucket].perKeyLimit;
  }

  /*
   * Extracts a hashed identifier for the presented API key or Bearer token so
   * per-credential MCP rate limiting never writes raw secrets into Redis keys.
   */
  public static resolveCredentialKey(req: ExpressRequest): string | undefined {
    const headers: Record<string, string | Array<string> | undefined> =
      (req.headers as Record<string, string | Array<string> | undefined>) || {};

    const readSingleHeader: (name: string) => string | undefined = (
      name: string,
    ): string | undefined => {
      const raw: string | Array<string> | undefined = headers[name];
      if (typeof raw === "string") {
        const trimmed: string = raw.trim();
        return trimmed.length > 0 ? trimmed : undefined;
      }
      if (Array.isArray(raw) && raw.length > 0) {
        const trimmed: string = String(raw[0] || "").trim();
        return trimmed.length > 0 ? trimmed : undefined;
      }
      return undefined;
    };

    let credential: string | undefined =
      readSingleHeader("x-api-key") || readSingleHeader("apikey");

    if (!credential) {
      const authHeader: string | undefined = readSingleHeader("authorization");
      if (authHeader) {
        const match: RegExpMatchArray | null =
          authHeader.match(/^Bearer\s+(.+)$/i);
        credential = match?.[1] ? match[1].trim() : authHeader;
      }
    }

    if (!credential) {
      return undefined;
    }

    return createHash("sha256")
      .update(credential, "utf8")
      .digest("hex")
      .slice(0, 32);
  }

  /*
   * The client address to bill this request to: read from the trusted end of
   * X-Forwarded-For under TRUSTED_PROXY_HOPS, never the leftmost entry, which
   * the caller writes themselves - a spoofed value per request would be a
   * fresh bucket per request and no limit at all.
   */
  public static resolveClientIp(req: ExpressRequest): string {
    const clientIp: string | undefined = resolveTrustedClientIp(
      req as unknown as ClientIpRequestLike,
    );

    if (!clientIp) {
      // Unidentifiable callers share one bucket: the conservative direction.
      return "unknown";
    }

    return clientIp
      .slice(0, MAX_KEY_SEGMENT_LENGTH)
      .replace(/[^a-zA-Z0-9._:%\-[\]]/g, "_");
  }

  public static async consume(data: {
    bucket: McpOAuthRateLimitBucket;
    clientIp: string;
    credentialKey?: string | undefined;
  }): Promise<McpOAuthRateLimitDecision> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return { outcome: McpOAuthRateLimitOutcome.CounterUnavailable };
    }

    const config: BucketConfig = BUCKET_CONFIG[data.bucket];
    const windowMs: number = config.windowSeconds * 1000;
    const windowIndex: number = Math.floor(Date.now() / windowMs);

    const fixedCounters: Array<
      FixedRateLimitCounterSpec<McpOAuthRateLimitBucket>
    > =
      config.perKeyLimit && data.credentialKey
        ? [
            {
              scope: data.bucket,
              key: `${KEY_PREFIX}${data.bucket}:key:${data.credentialKey}:${windowIndex}`,
              limit: config.perKeyLimit,
            },
          ]
        : [];

    try {
      /*
       * Counted by ClientRateLimitCounter: under the client's address, and
       * for an IPv6 client under its /64 as well. The expiry is set only by
       * the write that created a key. Re-issuing it on every increment would
       * slide the window for as long as the load continued, and a caller
       * that tripped the limit once could never recover.
       */
      const refusal: ClientRateLimitRefusal<McpOAuthRateLimitBucket> | null =
        await ClientRateLimitCounter.count<McpOAuthRateLimitBucket>({
          redis: client,
          clientIp: data.clientIp,
          ttlSeconds: config.windowSeconds * TTL_MULTIPLIER,
          counters: [
            {
              scope: data.bucket,
              keyFor: (clientKey: string): string => {
                return `${KEY_PREFIX}${data.bucket}:${clientKey}:${windowIndex}`;
              },
              limit: config.limit,
            },
          ],
          ...(fixedCounters.length > 0 ? { fixedCounters } : {}),
        });

      if (!refusal) {
        return { outcome: McpOAuthRateLimitOutcome.Allowed };
      }

      return {
        outcome: McpOAuthRateLimitOutcome.RateLimited,
        retryAfterSeconds: Math.max(
          1,
          Math.ceil((windowMs - (Date.now() % windowMs)) / 1000),
        ),
        isFirstRejectionInWindow: refusal.isFirstRefusalInWindow,
        ipv6Network64: refusal.ipv6Network64,
      };
    } catch (err) {
      if (McpOAuthRateLimit.shouldLogCounterUnavailable()) {
        logger.warn(
          `McpOAuthRateLimit: counter failed for a ${data.bucket} request from ${data.clientIp}`,
        );
        logger.warn(err);
      }

      return { outcome: McpOAuthRateLimitOutcome.CounterUnavailable };
    }
  }

  /*
   * Express middleware for one bucket. `onRejected` writes the refusal,
   * because the endpoints do not share a body format: the OAuth ones answer
   * `{ error, error_description }`, the consent ones the API's `{ message }`.
   */
  public static getMiddleware(
    bucket: McpOAuthRateLimitBucket,
    onRejected: McpOAuthRateLimitRejectionHandler,
  ): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      const clientIp: string = McpOAuthRateLimit.resolveClientIp(req);
      const credentialKey: string | undefined = BUCKET_CONFIG[bucket]
        .perKeyLimit
        ? McpOAuthRateLimit.resolveCredentialKey(req)
        : undefined;

      const decision: McpOAuthRateLimitDecision =
        await McpOAuthRateLimit.consume({
          bucket,
          clientIp,
          ...(credentialKey ? { credentialKey } : {}),
        });

      if (decision.outcome === McpOAuthRateLimitOutcome.RateLimited) {
        if (decision.retryAfterSeconds) {
          res.setHeader("Retry-After", String(decision.retryAfterSeconds));
        }

        // One line per address (or /64) per window, not one per request.
        if (decision.isFirstRejectionInWindow) {
          logger.warn(
            decision.ipv6Network64
              ? `McpOAuthRateLimit: rejected ${bucket} requests from ${clientIp} (${ClientRateLimitCounter.describeLimit(
                  bucket,
                  decision.ipv6Network64,
                )})`
              : `McpOAuthRateLimit: rejected ${bucket} requests from ${clientIp}`,
          );
        }

        return onRejected({
          req,
          res,
          statusCode: 429,
          retryAfterSeconds: decision.retryAfterSeconds,
        });
      }

      if (decision.outcome === McpOAuthRateLimitOutcome.CounterUnavailable) {
        if (BUCKET_CONFIG[bucket].failClosed) {
          return onRejected({ req, res, statusCode: 503 });
        }

        if (McpOAuthRateLimit.shouldLogCounterUnavailable()) {
          logger.warn(
            `McpOAuthRateLimit: rate limit counter unavailable, allowing ${bucket} requests unthrottled`,
          );
        }
      }

      return next();
    };
  }

  /*
   * A Redis outage sends EVERY request down the unavailable path, so an
   * unguarded log line there is one per request for as long as it lasts.
   */
  private static shouldLogCounterUnavailable(): boolean {
    const now: number = Date.now();

    if (
      now - McpOAuthRateLimit.counterUnavailableLastLoggedAt <
      COUNTER_UNAVAILABLE_LOG_INTERVAL_MS
    ) {
      return false;
    }

    McpOAuthRateLimit.counterUnavailableLastLoggedAt = now;

    return true;
  }
}
