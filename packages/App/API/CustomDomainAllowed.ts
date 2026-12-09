import InMemoryTTLCache from "Common/Server/Infrastructure/InMemoryTTLCache";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import resolveTrustedClientIp, {
  ClientIpRequestLike,
} from "Common/Server/Utils/ClientIp";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  OneUptimeResponse,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import ClientRateLimitCounter, {
  ClientRateLimitRefusal,
} from "Common/Server/Utils/RateLimit/ClientRateLimitCounter";

/*
 * WHETHER A NAME IS ONE OF THIS ONEUPTIME'S CUSTOM DOMAINS (#12981)
 *
 * GET /status-page-api/custom-domain-allowed?domain=status.example.com
 * (the ingress hands it on as /api/status-page/custom-domain-allowed)
 * answers 200 when the name is the domain of a status page, a dashboard or
 * a form whose CNAME record OneUptime has verified, and 404 otherwise, with
 * no body. It is the question a proxy of your own asks before it orders a
 * certificate for a name a browser sent it - Caddy's on_demand_tls `ask` -
 * so the proxy serves each new custom domain over HTTPS with no change to
 * its configuration, and never orders one for a name that is not
 * OneUptime's: a name nobody verified gets no certificate, as OneUptime's
 * own orders never do.
 *
 * It takes no token: the proxy asks it, and what it says - whether a name
 * points here - anyone can read from DNS. It says nothing more, not even
 * whose the name is. A name's answer is kept a minute in each process, so
 * a newly verified domain is served within a minute, and asking for one
 * name again costs no read. Each address may ask CUSTOM_DOMAIN_ALLOWED_
 * LIMIT_PER_MINUTE times a minute, counted as every other per-address limit
 * is (ClientRateLimitCounter): a flood of made-up names, through the proxy
 * or straight here, is refused before it costs reads. Over the limit it
 * answers 429, which a proxy takes for no; it asks again at the name's next
 * visit. Without Valkey, nothing is counted and every question is answered.
 */

// How long a name's answer is kept.
export const CUSTOM_DOMAIN_ALLOWED_CACHE_MS: number = 60 * 1000;

// The names whose answers one process keeps at most.
export const CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES: number = 10_000;

// How many questions one address may ask a minute.
export const CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE: number = 300;

const RATE_LIMIT_WINDOW_SECONDS: number = 60;

// Keys outlive their window by one, so a request on a boundary never reads a reclaimed key.
const RATE_LIMIT_TTL_MULTIPLIER: number = 2;

const RATE_LIMIT_KEY_PREFIX: string = "cdallowed:rl:";

const MAX_KEY_SEGMENT_LENGTH: number = 64;

const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: number = 60 * 1000;

// The longest name DNS has room for, and the longest label.
const MAX_DOMAIN_LENGTH: number = 253;
const LABEL: RegExp = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const DIGITS_ONLY: RegExp = /^[0-9]+$/;

export enum CustomDomainAllowedAnswer {
  Allowed = 200,
  NotOurs = 404,
  TooOften = 429,
}

/*
 * The name a question asks about, as the domains are kept - lower case,
 * without a trailing dot - or null for anything that is not a host name a
 * certificate could be ordered for: no name, an address, a wildcard, a port,
 * a path, a name of one label.
 */
export const domainAskedAbout: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  let name: string = value.trim().toLowerCase();

  if (name.endsWith(".")) {
    name = name.slice(0, -1);
  }

  if (!name || name.length > MAX_DOMAIN_LENGTH) {
    return null;
  }

  const labels: Array<string> = name.split(".");

  if (
    labels.length < 2 ||
    !labels.every((label: string): boolean => {
      return LABEL.test(label);
    }) ||
    // An IPv4 address is no domain: its last label is all digits.
    DIGITS_ONLY.test(labels[labels.length - 1]!)
  ) {
    return null;
  }

  return name;
};

/*
 * Whether a verified status page, dashboard or form has this name. Each
 * read asks for one row by its name, which the domains' tables index.
 */
const isVerifiedCustomDomain: (domain: string) => Promise<boolean> = async (
  domain: string,
): Promise<boolean> => {
  const query: { fullDomain: string; isCnameVerified: boolean } = {
    fullDomain: domain,
    isCnameVerified: true,
  };

  if (
    await StatusPageDomainService.findOneBy({
      query: query,
      select: { _id: true },
      props: { isRoot: true },
    })
  ) {
    return true;
  }

  if (
    await DashboardDomainService.findOneBy({
      query: query,
      select: { _id: true },
      props: { isRoot: true },
    })
  ) {
    return true;
  }

  return Boolean(
    await FormDomainService.findOneBy({
      query: query,
      select: { _id: true },
      props: { isRoot: true },
    }),
  );
};

/*
 * The answers, kept a minute per name, and read once at a time however
 * many ask about one name at once. A read that fails says no and is not
 * kept: the proxy asks again at the name's next visit.
 */
export class CustomDomainAllowedReader {
  private readonly kept: InMemoryTTLCache<boolean>;
  private readonly reading: Map<string, Promise<boolean>> = new Map();

  public constructor(
    private readonly read: (
      domain: string,
    ) => Promise<boolean> = isVerifiedCustomDomain,
    maxEntries: number = CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES,
  ) {
    this.kept = new InMemoryTTLCache<boolean>(maxEntries);
  }

  public async isAllowed(domain: string): Promise<boolean> {
    const kept: boolean | undefined = this.kept.get(domain);

    if (kept !== undefined) {
      return kept;
    }

    let pending: Promise<boolean> | undefined = this.reading.get(domain);

    if (!pending) {
      pending = this.readAndKeep(domain).finally(() => {
        this.reading.delete(domain);
      });
      this.reading.set(domain, pending);
    }

    return await pending;
  }

  public clear(): void {
    this.kept.clear();
    this.reading.clear();
  }

  private async readAndKeep(domain: string): Promise<boolean> {
    try {
      const allowed: boolean = await this.read(domain);

      this.kept.set(domain, allowed, CUSTOM_DOMAIN_ALLOWED_CACHE_MS);

      return allowed;
    } catch (err) {
      logger.error(
        `GET /status-page-api/custom-domain-allowed: whether ${domain} is a custom domain could not be read, so it answers no.`,
      );
      logger.error(err);

      return false;
    }
  }
}

export interface CustomDomainAllowedRateLimitDecision {
  isRefused: boolean;
  retryAfterSeconds?: number | undefined;
  // Only for the request that first went over the limit in its window.
  isFirstRefusalInWindow?: boolean | undefined;
  ipv6Network64?: string | undefined;
}

export class CustomDomainAllowedRateLimit {
  private static counterUnavailableLastLoggedAt: number = 0;

  // The address to count the question against, from the trusted end of X-Forwarded-For.
  public static resolveClientIp(req: ExpressRequest): string {
    const clientIp: string | undefined = resolveTrustedClientIp(
      req as unknown as ClientIpRequestLike,
    );

    if (!clientIp) {
      // An address that cannot be told shares one bucket: no allowance of its own.
      return "unknown";
    }

    return clientIp
      .slice(0, MAX_KEY_SEGMENT_LENGTH)
      .replace(/[^a-zA-Z0-9._:%\-[\]]/g, "_");
  }

  // Counts one question, and decides. Never throws: without a counter, nothing is refused.
  public static async consume(
    clientIp: string,
  ): Promise<CustomDomainAllowedRateLimitDecision> {
    const redis: ClientType | null = Redis.getClient();

    if (!redis || !Redis.isConnected()) {
      CustomDomainAllowedRateLimit.logCounterUnavailable(null);
      return { isRefused: false };
    }

    const windowMs: number = RATE_LIMIT_WINDOW_SECONDS * 1000;
    const windowIndex: number = Math.floor(Date.now() / windowMs);

    try {
      const refusal: ClientRateLimitRefusal<string> | null =
        await ClientRateLimitCounter.count<string>({
          redis: redis,
          clientIp: clientIp,
          ttlSeconds: RATE_LIMIT_WINDOW_SECONDS * RATE_LIMIT_TTL_MULTIPLIER,
          counters: [
            {
              scope: "custom-domain-allowed",
              keyFor: (clientKey: string): string => {
                return `${RATE_LIMIT_KEY_PREFIX}${clientKey}:${windowIndex}`;
              },
              limit: CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE,
            },
          ],
        });

      if (!refusal) {
        return { isRefused: false };
      }

      return {
        isRefused: true,
        retryAfterSeconds: Math.max(
          1,
          Math.ceil((windowMs - (Date.now() % windowMs)) / 1000),
        ),
        isFirstRefusalInWindow: refusal.isFirstRefusalInWindow,
        ipv6Network64: refusal.ipv6Network64,
      };
    } catch (err) {
      CustomDomainAllowedRateLimit.logCounterUnavailable(err);
      return { isRefused: false };
    }
  }

  private static logCounterUnavailable(err: unknown): void {
    const now: number = Date.now();

    if (
      now - CustomDomainAllowedRateLimit.counterUnavailableLastLoggedAt <
      COUNTER_UNAVAILABLE_LOG_INTERVAL_MS
    ) {
      return;
    }

    CustomDomainAllowedRateLimit.counterUnavailableLastLoggedAt = now;

    logger.warn(
      "GET /status-page-api/custom-domain-allowed: the rate limit counter is unavailable, so questions are answered without a limit.",
    );

    if (err) {
      logger.warn(err);
    }
  }
}

const reader: CustomDomainAllowedReader = new CustomDomainAllowedReader();

// What the route answers: a status, and never a body.
const answer: (
  res: ExpressResponse,
  status: CustomDomainAllowedAnswer,
) => void = (res: ExpressResponse, status: CustomDomainAllowedAnswer): void => {
  const oneUptimeResponse: OneUptimeResponse = res as OneUptimeResponse;

  oneUptimeResponse.set("Cache-Control", "no-store");
  oneUptimeResponse.set("X-Robots-Tag", "noindex");
  oneUptimeResponse.logBody = { status: status };
  oneUptimeResponse.status(status).end();
};

export const answerCustomDomainAllowed: (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<void> = async (
  req: ExpressRequest,
  res: ExpressResponse,
): Promise<void> => {
  const clientIp: string = CustomDomainAllowedRateLimit.resolveClientIp(req);
  const decision: CustomDomainAllowedRateLimitDecision =
    await CustomDomainAllowedRateLimit.consume(clientIp);

  if (decision.isRefused) {
    if (decision.retryAfterSeconds) {
      res.setHeader("Retry-After", String(decision.retryAfterSeconds));
    }

    // The request that crossed the limit only: which address.
    if (decision.isFirstRefusalInWindow) {
      logger.warn(
        `GET /status-page-api/custom-domain-allowed: refused questions from ${clientIp} (${ClientRateLimitCounter.describeLimit(
          "custom-domain-allowed",
          decision.ipv6Network64,
        )}).`,
      );
    }

    answer(res, CustomDomainAllowedAnswer.TooOften);
    return;
  }

  const domain: string | null = domainAskedAbout(req.query["domain"]);

  if (!domain) {
    answer(res, CustomDomainAllowedAnswer.NotOurs);
    return;
  }

  answer(
    res,
    (await reader.isAllowed(domain))
      ? CustomDomainAllowedAnswer.Allowed
      : CustomDomainAllowedAnswer.NotOurs,
  );
};

const router: ExpressRouter = Express.getRouter();

router.get("/custom-domain-allowed", answerCustomDomainAllowed);

export default router;
