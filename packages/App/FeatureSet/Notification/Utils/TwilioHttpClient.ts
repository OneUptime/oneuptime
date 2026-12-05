import logger from "Common/Server/Utils/Logger";
import OutboundProxyAgents from "Common/Server/Utils/OutboundProxyAgents";
import {
  getNeverReachedWaitInMs,
  isNeverReached,
  NEVER_REACHED_MAX_RETRIES,
  NEVER_REACHED_RETRY_BUDGET_IN_MS,
} from "Common/Server/Utils/Notification/NeverReachedRequest";
import Sleep from "Common/Types/Sleep";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import ProxyTunnelRefusal from "Common/Utils/ProxyTunnelRefusal";
import type { InternalAxiosRequestConfig } from "axios";
import { createHash } from "crypto";
import fs from "fs";
import http from "http";
import https from "https";
import type Twilio from "twilio";
import RequestClient from "twilio/lib/base/RequestClient";
import TwilioRequestTries from "./TwilioRequestTries";

/*
 * TWILIO'S SMS AND CALLS GO THROUGH THE OUTBOUND PROXY AS EVERY OTHER
 * REQUEST OF THE SERVER DOES (issue #10721).
 *
 * Twilio's helper library routes its requests itself. Its RequestClient
 * sends with axios's proxy off, on an https agent of its own: an
 * https-proxy-agent for HTTP_PROXY when that is set, and nothing else. So
 * it ignored HTTPS_PROXY and ALL_PROXY - a server whose environment names
 * its proxy in HTTPS_PROXY alone, the usual way for an https-only egress,
 * sent its SMS and calls directly, which fails where the internet is
 * reachable only through the proxy - ignored NO_PROXY, and decided once,
 * when the client was made, for every Twilio host. Through HTTP_PROXY it
 * also dropped TWILIO_CA_BUNDLE and its socket timeout.
 *
 * Every Twilio client OneUptime makes is handed a RequestClient of its own
 * (create()), whose axios instance routes each request: its agent goes
 * through the proxy OutboundProxyAgents decides for the request's URL
 * (HTTPS_PROXY, then ALL_PROXY, apart from the hosts NO_PROXY names), or
 * directly, with Twilio's own timeout and CA bundle on the connection to
 * Twilio, never on the proxy's.
 *
 * An install that set HTTP_PROXY alone sent its SMS and calls through it,
 * the one variable Twilio read, and keeps doing so: when no proxy is chosen
 * for a Twilio host and NO_PROXY does not name it, HTTP_PROXY carries its
 * requests - the proxy an http request to that host and port would take -
 * and the server says so once in its log.
 *
 * A tunnel the proxy refuses fails as its refusal (ProxyTunnelRefusal),
 * which never names the proxy: an SMS's or a call's log shows its error.
 *
 * OutboundAxiosRoutingGuard holds every Twilio client of the server to it.
 */

export const TWILIO_HTTP_PROXY_FALLBACK_MESSAGE: string =
  "Twilio's SMS and calls go through the outbound proxy set in HTTP_PROXY, because neither HTTPS_PROXY nor ALL_PROXY is set: Twilio's own client read HTTP_PROXY alone, so they keep going where they went. Every other HTTPS request of this server goes directly. To send them all through a proxy, set HTTPS_PROXY to it too.";

// The variable Twilio's own client read its proxy from, alone.
const TWILIO_OWN_PROXY_VARIABLE: string = "HTTP_PROXY";

// The default port of an https URL, which its http twin names (getProxyFor).
const HTTPS_DEFAULT_PORT: string = "443";

/*
 * Twilio answers 429 when an account sends more requests at once than it
 * may: the request is turned away before anything is sent, so Twilio's
 * client sends it again (autoRetry) - at most this many times, each after a
 * wait that doubles from 200 ms with full jitter, up to
 * TWILIO_MAX_RETRY_DELAY_IN_MS: 6 seconds of waiting at most, well inside
 * the 30 seconds a worker waits for the Notification service to answer.
 * Twilio's client retries nothing else. A request that never reached Twilio
 * sent nothing either, and is sent again too (sendAgainIfNeverReached,
 * #12947); no other answer, and no request that may have gone out, is - so
 * no SMS or call can go out twice.
 */
export const TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS: number = 5;
export const TWILIO_MAX_RETRY_DELAY_IN_MS: number = 3 * 1000;

// What a request keeps across its tries (sendAgainIfNeverReached).
interface TriedRequestConfig extends InternalAxiosRequestConfig {
  // When its first try was made.
  oneUptimeFirstTriedAt?: number | undefined;
  // How often it was sent again because it never reached Twilio.
  oneUptimeNeverReachedRetries?: number | undefined;
}

export default class TwilioHttpClient {
  // Whether the HTTP_PROXY fallback was logged: once a process.
  private static fallbackLogged: boolean = false;
  // Cached CA bundle file bytes by path so fs.readFileSync runs once per path.
  private static caBundleCache: Map<string, Buffer> = new Map<string, Buffer>();
  // Shared keep-alive HTTP(S) agents keyed by route, CA bundle path, and timeout.
  private static sharedAgents: OldestKeyMap<string, http.Agent> =
    new OldestKeyMap<string, http.Agent>();
  // Bounded LRU cache of pooled Twilio clients keyed by hashed credentials.
  private static clientPool: OldestKeyMap<string, Twilio.Twilio> =
    new OldestKeyMap<string, Twilio.Twilio>();
  private static readonly MAX_POOLED_CLIENTS: number = 200;
  private static readonly MAX_SHARED_AGENTS: number = 64;

  /*
   * Return a pooled Twilio client for (accountSid, authToken) so repeated SMS
   * and call sends reuse the same client and keep-alive HTTPS socket pool.
   * Each caller passes a factory calling Twilio(..., { httpClient: TwilioHttpClient.create() })
   * so OutboundAxiosRoutingGuard still verifies every call site.
   */
  public static getOrCreateClient(data: {
    accountSid: string;
    authToken: string;
    createClient: () => Twilio.Twilio;
    isMocked?: boolean | undefined;
  }): Twilio.Twilio {
    if (data.isMocked) {
      return data.createClient();
    }

    const caBundlePath: string = process.env["TWILIO_CA_BUNDLE"] || "";
    const key: string = createHash("sha256")
      .update(JSON.stringify([data.accountSid, data.authToken, caBundlePath]))
      .digest("hex");

    const existing: Twilio.Twilio | undefined =
      TwilioHttpClient.clientPool.get(key);

    if (existing) {
      // Refresh LRU position.
      TwilioHttpClient.clientPool.delete(key);
      TwilioHttpClient.clientPool.set(key, existing);
      return existing;
    }

    if (
      TwilioHttpClient.clientPool.size >= TwilioHttpClient.MAX_POOLED_CLIENTS
    ) {
      const oldestKey: string | undefined =
        TwilioHttpClient.clientPool.oldestKey();

      if (oldestKey !== undefined) {
        TwilioHttpClient.clientPool.delete(oldestKey);
      }
    }

    const created: Twilio.Twilio = data.createClient();
    TwilioHttpClient.clientPool.set(key, created);
    return created;
  }

  public static getPooledClientCount(): number {
    return TwilioHttpClient.clientPool.size;
  }

  public static destroyPooledClientsAndAgents(): void {
    for (const agent of TwilioHttpClient.sharedAgents.values()) {
      agent.destroy();
    }
    TwilioHttpClient.sharedAgents.clear();
    TwilioHttpClient.clientPool.clear();
    TwilioHttpClient.caBundleCache.clear();
  }

  /*
   * The http client a Twilio client is handed:
   * Twilio(accountSid, authToken, { httpClient: TwilioHttpClient.create() }).
   * Its requests are Twilio's own - the same authentication, form encoding
   * and timeout - each on the route decided for its URL, sharing pooled
   * keep-alive agents across requests, and sent again when Twilio answers
   * 429 (TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS) or it never reached Twilio
   * (sendAgainIfNeverReached); a request sent again goes through the same
   * route. Each request counts for the send it is made for
   * (TwilioRequestTries).
   */
  public static create(): RequestClient {
    const caBundlePath: string | undefined = process.env["TWILIO_CA_BUNDLE"];
    const cachedCa: Buffer | undefined =
      TwilioHttpClient.readCachedCaBundle(caBundlePath);
    // Pass cached CA into RequestClient so Twilio's constructor skips fs.readFileSync.
    const client: RequestClient = new RequestClient({
      keepAlive: true,
      autoRetry: true,
      maxRetries: TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS,
      maxRetryDelay: TWILIO_MAX_RETRY_DELAY_IN_MS,
      ...(cachedCa !== undefined ? { ca: cachedCa } : {}),
    });
    const agentOptions: https.AgentOptions = {
      timeout: client.defaultTimeout,
      ...(cachedCa !== undefined ? { ca: cachedCa } : {}),
    };

    client.axios.interceptors.request.use(
      (config: InternalAxiosRequestConfig): InternalAxiosRequestConfig => {
        // One more request to Twilio, for the send it is made for (#12947).
        TwilioRequestTries.countOne();

        const tried: TriedRequestConfig = config as TriedRequestConfig;
        tried.oneUptimeFirstTriedAt = tried.oneUptimeFirstTriedAt ?? Date.now();

        return TwilioHttpClient.route({
          config: config,
          agentOptions: agentOptions,
          caBundlePath: caBundlePath ?? "",
        });
      },
    );

    // A request that never reached Twilio is sent again (#12947).
    client.axios.interceptors.response.use(
      undefined,
      (error: unknown): Promise<unknown> => {
        return TwilioHttpClient.sendAgainIfNeverReached(client, error);
      },
    );

    /*
     * A tunnel the proxy refused fails as its refusal, which names where the
     * request was going and what the proxy answered, never the proxy:
     * Node's own error names its address, and an SMS's or a call's log
     * shows its error to the project.
     */
    client.axios.interceptors.response.use(
      undefined,
      (error: unknown): Promise<never> => {
        return Promise.reject(TwilioHttpClient.asProxyRefusal(error) || error);
      },
    );

    return client;
  }

  /*
   * A request that never reached Twilio - api.twilio.com did not resolve,
   * or its connection was refused (NeverReachedRequest) - sent nothing, so
   * it is sent again (#12947): at most NEVER_REACHED_MAX_RETRIES times, a
   * second and then two after the try before, while that is inside
   * NEVER_REACHED_RETRY_BUDGET_IN_MS of its first try - the worker waiting
   * on the SMS or call waits 30 seconds in all. Any other failure is the
   * request's, as it was: a reset, a hang-up or a timeout may come after
   * Twilio took the message, and is never sent again.
   */
  public static async sendAgainIfNeverReached(
    client: RequestClient,
    error: unknown,
  ): Promise<unknown> {
    const config: TriedRequestConfig | undefined = (
      error as { config?: TriedRequestConfig | undefined } | null
    )?.config;

    if (!config || !isNeverReached(error)) {
      throw error;
    }

    const retries: number = config.oneUptimeNeverReachedRetries || 0;
    const waitInMs: number = getNeverReachedWaitInMs(retries + 1);
    const firstTriedAt: number = config.oneUptimeFirstTriedAt ?? Date.now();

    if (
      retries >= NEVER_REACHED_MAX_RETRIES ||
      Date.now() - firstTriedAt + waitInMs > NEVER_REACHED_RETRY_BUDGET_IN_MS
    ) {
      throw error;
    }

    config.oneUptimeNeverReachedRetries = retries + 1;

    await Sleep.sleep(waitInMs);

    return await client.axios(config);
  }

  // A refused tunnel, in ProxyTunnelRefusal's words; null for another error.
  public static asProxyRefusal(error: unknown): Error | null {
    const words: string | null = ProxyTunnelRefusal.describe(error);

    if (!words) {
      return null;
    }

    const refusal: Error = new Error(words);

    refusal.name = "OutboundProxyRefusal";

    return refusal;
  }

  /*
   * The proxy a Twilio request to `url` goes through, or null to go
   * directly: the one every request of the server takes (HTTPS_PROXY, then
   * ALL_PROXY, apart from NO_PROXY's hosts), else HTTP_PROXY, when the
   * environment sets it, for an https host NO_PROXY does not name.
   */
  public static getProxyFor(url: URL): URL | null {
    const proxy: URL | null = OutboundProxyAgents.getProxyFor(url);

    if (
      proxy ||
      url.protocol !== "https:" ||
      !(process.env[TWILIO_OWN_PROXY_VARIABLE] || "").trim()
    ) {
      return proxy;
    }

    /*
     * The proxy an http request to the same host and port would take:
     * HTTP_PROXY, read as every request reads it, unless NO_PROXY names
     * that host and port.
     */
    const twin: URL = new URL(url.href);

    twin.protocol = "http:";
    twin.port = url.port || HTTPS_DEFAULT_PORT;

    const fallback: URL | null = OutboundProxyAgents.getProxyFor(twin);

    if (fallback && !TwilioHttpClient.fallbackLogged) {
      TwilioHttpClient.fallbackLogged = true;
      logger.warn(TWILIO_HTTP_PROXY_FALLBACK_MESSAGE);
    }

    return fallback;
  }

  // Forgets that the fallback was logged: for tests.
  public static resetFallbackLog(): void {
    TwilioHttpClient.fallbackLogged = false;
  }

  /*
   * A request's config, on a shared keep-alive agent of the route decided for
   * its URL, with axios's proxy off (Twilio sets it off itself). A request
   * whose URL cannot be read - Twilio sends none - is left on Twilio's own
   * agent.
   */
  private static route(data: {
    config: InternalAxiosRequestConfig;
    agentOptions: https.AgentOptions;
    caBundlePath: string;
  }): InternalAxiosRequestConfig {
    const url: URL | null = TwilioHttpClient.readUrl(data.config.url);

    if (!url) {
      return data.config;
    }

    const isHttps: boolean = url.protocol === "https:";
    const proxy: URL | null = TwilioHttpClient.getProxyFor(url);
    const key: string = `${isHttps ? "https" : "http"} ${proxy ? proxy.href : "direct"} ${data.agentOptions.timeout || 0} ${data.caBundlePath}`;
    let agent: http.Agent | undefined = TwilioHttpClient.sharedAgents.get(key);

    if (!agent) {
      if (
        TwilioHttpClient.sharedAgents.size >= TwilioHttpClient.MAX_SHARED_AGENTS
      ) {
        const oldestKey: string | undefined =
          TwilioHttpClient.sharedAgents.oldestKey();

        if (oldestKey !== undefined) {
          const evicted: http.Agent | undefined =
            TwilioHttpClient.sharedAgents.get(oldestKey);
          TwilioHttpClient.sharedAgents.delete(oldestKey);
          evicted?.destroy();
        }
      }

      const proxyEnv: http.AgentOptions["proxyEnv"] =
        OutboundProxyAgents.getProxyEnvThrough(url, proxy);

      agent = isHttps
        ? new https.Agent({
            keepAlive: true,
            keepAliveMsecs: 30 * 1000,
            maxSockets: 50,
            maxFreeSockets: 10,
            ...data.agentOptions,
            proxyEnv: proxyEnv,
          })
        : new http.Agent({
            keepAlive: true,
            keepAliveMsecs: 30 * 1000,
            maxSockets: 50,
            maxFreeSockets: 10,
            timeout: data.agentOptions.timeout,
            proxyEnv: proxyEnv,
          });
      TwilioHttpClient.sharedAgents.set(key, agent);
    }

    if (isHttps) {
      data.config.httpsAgent = agent;
    } else {
      data.config.httpAgent = agent;
    }

    data.config.proxy = false;

    return data.config;
  }

  /*
   * Read the TWILIO_CA_BUNDLE file once per unique file path instead of
   * calling fs.readFileSync on every SMS or call.
   */
  private static readCachedCaBundle(
    caBundlePath: string | undefined,
  ): Buffer | undefined {
    if (caBundlePath === undefined) {
      return undefined;
    }

    let cached: Buffer | undefined =
      TwilioHttpClient.caBundleCache.get(caBundlePath);

    if (!cached) {
      cached = fs.readFileSync(caBundlePath);
      TwilioHttpClient.caBundleCache.set(caBundlePath, cached);
    }

    return cached;
  }

  // An http or https URL, or null.
  private static readUrl(value: string | undefined): URL | null {
    if (!value) {
      return null;
    }

    try {
      const url: URL = new URL(value);

      return url.protocol === "https:" || url.protocol === "http:" ? url : null;
    } catch {
      return null;
    }
  }
}
