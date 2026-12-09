import crypto from "crypto";
import {
  HttpTemplateMethod,
  HttpTemplateTokenAuthMode,
  HttpTemplateTokenContentType,
  isValidHttpUrl,
  VALID_HTTP_TEMPLATE_METHODS,
  VALID_HTTP_TEMPLATE_TOKEN_AUTH_MODES,
  VALID_HTTP_TEMPLATE_TOKEN_CONTENT_TYPES,
} from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";
import {
  extractJsonPath,
  HttpTemplateEscapeMode,
  HttpTemplateVariables,
  inferEscapeModeFromContentType,
  renderTemplate,
} from "./HttpTemplateRenderer";

/*
 * OAUTH 2.0 CLIENT-CREDENTIALS & CUSTOM LOGIN TOKEN MANAGER FOR HTTP TEMPLATE
 * SMS & CALL PROVIDERS (#13420).
 *
 * Acquires short-lived access/session tokens from internal OAuth2 identity
 * providers (Keycloak, Authentik, ADFS) or custom JSON/form login endpoints
 * (such as Wazo `wazo-auth`), caches them per config slot with proactive
 * refresh before expiry, deduplicates concurrent burst fetches, and scrubs
 * both client credentials and minted tokens from every error and log.
 */

export const TOKEN_REFRESH_SAFETY_BUFFER_MS: number = 30_000;
export const DEFAULT_TOKEN_TTL_SECONDS: number = 300;

const HEADER_NAME_PATTERN: RegExp = /^[!#$%&'*+\-.^_`|~0-9a-zA-Z]+$/;
const PREFIX_TRAILING_DELIMITER_PATTERN: RegExp = /[\s:=]$/;
const PASSWORD_TEMPLATE_VAR_PATTERN: RegExp = /\{\{\s*password\b/;

export interface HttpTemplateTokenExchangeConfig {
  mode: Exclude<HttpTemplateTokenAuthMode, "none">;
  tokenUrl: string;
  tokenMethod: HttpTemplateMethod;
  tokenContentType: HttpTemplateTokenContentType;
  tokenBodyTemplate?: string | undefined;
  oauth2ClientId?: string | undefined;
  oauth2ClientSecret?: string | undefined;
  oauth2Scope?: string | undefined;
  username?: string | undefined;
  password?: string | undefined;
  authToken?: string | undefined;
  tokenResponseJsonPath: string;
  tokenExpiresInJsonPath: string;
  tokenHeaderName: string;
  tokenHeaderPrefix: string;
  providerLabel: string;
  timeoutMs?: number | undefined;
  tls?:
    | {
        ca?: string | undefined;
        rejectUnauthorized?: boolean | undefined;
      }
    | undefined;
}

export interface AcquiredHttpTemplateToken {
  token: string;
  cacheKey: string;
  headerName: string;
  headerPrefix: string;
  expiresAtMs: number;
}

interface CachedTokenEntry {
  token: string;
  expiresAtMs: number;
  refreshAfterMs: number;
}

const tokenCache: Map<string, CachedTokenEntry> = new Map();
const inFlightFetches: Map<string, Promise<CachedTokenEntry>> = new Map();

function readTrimmed(
  obj: JSONObject | undefined,
  ...keys: Array<string>
): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];
    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim();
    }
  }

  return "";
}

function readRaw(obj: JSONObject | undefined, ...keys: Array<string>): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];
    if (typeof val === "string" && val.length > 0) {
      return val;
    }
  }

  return "";
}

export function formatTokenHeaderValue(
  headerPrefix: string,
  token: string,
): string {
  if (headerPrefix === "") {
    return token;
  }

  if (PREFIX_TRAILING_DELIMITER_PATTERN.test(headerPrefix)) {
    return `${headerPrefix}${token}`;
  }

  return `${headerPrefix} ${token}`;
}

export function extractTokenExchangeConfig(data: {
  config: JSONObject | undefined;
  secrets: JSONObject | undefined;
  providerLabel: string;
  timeoutMs?: number | undefined;
  tls?:
    | {
        ca?: string | undefined;
        rejectUnauthorized?: boolean | undefined;
      }
    | undefined;
}): HttpTemplateTokenExchangeConfig | null {
  const config: JSONObject = data.config || {};
  const secrets: JSONObject = data.secrets || {};

  const rawMode: string = readTrimmed(config, "tokenAuthMode") || "none";

  if (
    !(VALID_HTTP_TEMPLATE_TOKEN_AUTH_MODES as ReadonlyArray<string>).includes(
      rawMode,
    )
  ) {
    throw new BadDataException(
      `${data.providerLabel}: Token Auth Mode must be none, oauth2-client-credentials, or custom-login.`,
    ).asUserError();
  }

  if (rawMode === "none") {
    return null;
  }

  const mode: Exclude<HttpTemplateTokenAuthMode, "none"> = rawMode as Exclude<
    HttpTemplateTokenAuthMode,
    "none"
  >;

  const tokenUrl: string = readTrimmed(config, "tokenUrl");
  if (!tokenUrl || !isValidHttpUrl(tokenUrl)) {
    throw new BadDataException(
      `${data.providerLabel}: Token Endpoint URL must be a valid http:// or https:// URL when token authentication is enabled.`,
    ).asUserError();
  }

  const rawMethod: string =
    readTrimmed(config, "tokenMethod").toUpperCase() || "POST";
  if (
    !(VALID_HTTP_TEMPLATE_METHODS as ReadonlyArray<string>).includes(rawMethod)
  ) {
    throw new BadDataException(
      `${data.providerLabel}: Token HTTP Method must be POST, GET, or PUT.`,
    ).asUserError();
  }

  const defaultContentType: HttpTemplateTokenContentType =
    mode === "oauth2-client-credentials"
      ? "application/x-www-form-urlencoded"
      : "application/json";
  const rawContentType: string =
    readTrimmed(config, "tokenContentType") || defaultContentType;
  if (
    !(
      VALID_HTTP_TEMPLATE_TOKEN_CONTENT_TYPES as ReadonlyArray<string>
    ).includes(rawContentType)
  ) {
    throw new BadDataException(
      `${data.providerLabel}: Token Content-Type must be application/x-www-form-urlencoded or application/json.`,
    ).asUserError();
  }

  const tokenHeaderName: string =
    readTrimmed(config, "tokenHeaderName") || "Authorization";
  if (!HEADER_NAME_PATTERN.test(tokenHeaderName)) {
    throw new BadDataException(
      `${data.providerLabel}: Invalid Token Header Name "${tokenHeaderName}".`,
    ).asUserError();
  }

  const hasExplicitPrefix: boolean =
    Object.prototype.hasOwnProperty.call(config, "tokenHeaderPrefix") &&
    config["tokenHeaderPrefix"] !== undefined &&
    config["tokenHeaderPrefix"] !== null;
  const tokenHeaderPrefix: string = hasExplicitPrefix
    ? String(config["tokenHeaderPrefix"])
    : "Bearer ";

  const oauth2ClientId: string = readTrimmed(config, "oauth2ClientId");
  const oauth2ClientSecret: string = readRaw(secrets, "oauth2ClientSecret");
  const oauth2Scope: string = readTrimmed(config, "oauth2Scope");
  const username: string = readTrimmed(config, "authUsername", "username");
  const password: string = readRaw(secrets, "authPassword", "password");
  const authToken: string = readRaw(secrets, "authToken");
  const tokenBodyTemplate: string = readRaw(config, "tokenBodyTemplate");

  if (
    mode === "oauth2-client-credentials" &&
    (!oauth2ClientId || !oauth2ClientSecret)
  ) {
    throw new BadDataException(
      `${data.providerLabel}: OAuth2 Client ID and Client Secret are required for oauth2-client-credentials authentication.`,
    ).asUserError();
  }

  return {
    mode,
    tokenUrl,
    tokenMethod: rawMethod as HttpTemplateMethod,
    tokenContentType: rawContentType as HttpTemplateTokenContentType,
    tokenBodyTemplate: tokenBodyTemplate || undefined,
    oauth2ClientId: oauth2ClientId || undefined,
    oauth2ClientSecret: oauth2ClientSecret || undefined,
    oauth2Scope: oauth2Scope || undefined,
    username: username || undefined,
    password: password || undefined,
    authToken: authToken || undefined,
    tokenResponseJsonPath:
      readTrimmed(config, "tokenResponseJsonPath") || "access_token",
    tokenExpiresInJsonPath:
      readTrimmed(config, "tokenExpiresInJsonPath") || "expires_in",
    tokenHeaderName,
    tokenHeaderPrefix,
    providerLabel: data.providerLabel,
    timeoutMs: data.timeoutMs,
    tls: data.tls,
  };
}

export default class HttpTemplateTokenManager {
  // Clock seam for deterministic expiry & proactive refresh unit tests.
  public static now(): number {
    return Date.now();
  }

  public static clearCache(): void {
    tokenCache.clear();
    inFlightFetches.clear();
  }

  public static invalidate(cacheKey: string): void {
    tokenCache.delete(cacheKey);
  }

  public static buildCacheKey(
    slotIdentifier: string,
    cfg: HttpTemplateTokenExchangeConfig,
  ): string {
    return crypto
      .createHash("sha256")
      .update(
        JSON.stringify([
          slotIdentifier,
          cfg.mode,
          cfg.tokenUrl,
          cfg.tokenMethod,
          cfg.tokenContentType,
          cfg.tokenBodyTemplate || "",
          cfg.oauth2ClientId || "",
          cfg.oauth2ClientSecret || "",
          cfg.oauth2Scope || "",
          cfg.username || "",
          cfg.password || "",
          cfg.tokenResponseJsonPath,
          cfg.tokenExpiresInJsonPath,
        ]),
      )
      .digest("hex");
  }

  public static async getToken(data: {
    slotIdentifier: string;
    tokenConfig: HttpTemplateTokenExchangeConfig;
    extraSecretsToScrub?: Array<string> | undefined;
    forceRefresh?: boolean | undefined;
  }): Promise<AcquiredHttpTemplateToken> {
    const cacheKey: string = HttpTemplateTokenManager.buildCacheKey(
      data.slotIdentifier,
      data.tokenConfig,
    );
    const nowMs: number = HttpTemplateTokenManager.now();

    if (!data.forceRefresh) {
      const cached: CachedTokenEntry | undefined = tokenCache.get(cacheKey);
      if (cached && nowMs < cached.refreshAfterMs) {
        return {
          token: cached.token,
          cacheKey,
          headerName: data.tokenConfig.tokenHeaderName,
          headerPrefix: data.tokenConfig.tokenHeaderPrefix,
          expiresAtMs: cached.expiresAtMs,
        };
      }
    } else {
      tokenCache.delete(cacheKey);
    }

    const existingFlight: Promise<CachedTokenEntry> | undefined =
      inFlightFetches.get(cacheKey);
    if (existingFlight) {
      const entry: CachedTokenEntry = await existingFlight;
      return {
        token: entry.token,
        cacheKey,
        headerName: data.tokenConfig.tokenHeaderName,
        headerPrefix: data.tokenConfig.tokenHeaderPrefix,
        expiresAtMs: entry.expiresAtMs,
      };
    }

    const fetchPromise: Promise<CachedTokenEntry> =
      HttpTemplateTokenManager.fetchAndCacheToken(
        cacheKey,
        data.tokenConfig,
        data.extraSecretsToScrub || [],
      );
    inFlightFetches.set(cacheKey, fetchPromise);

    try {
      const entry: CachedTokenEntry = await fetchPromise;
      return {
        token: entry.token,
        cacheKey,
        headerName: data.tokenConfig.tokenHeaderName,
        headerPrefix: data.tokenConfig.tokenHeaderPrefix,
        expiresAtMs: entry.expiresAtMs,
      };
    } finally {
      inFlightFetches.delete(cacheKey);
    }
  }

  private static async fetchAndCacheToken(
    cacheKey: string,
    cfg: HttpTemplateTokenExchangeConfig,
    extraSecrets: Array<string>,
  ): Promise<CachedTokenEntry> {
    const headers: Record<string, string> = {
      Accept: "application/json",
    };

    const secretsToScrub: Array<string> = [...extraSecrets];
    if (cfg.oauth2ClientSecret) {
      secretsToScrub.push(cfg.oauth2ClientSecret);
    }
    if (cfg.password) {
      secretsToScrub.push(cfg.password);
    }
    if (cfg.authToken) {
      secretsToScrub.push(cfg.authToken);
    }

    let body: string | undefined = undefined;

    if (cfg.tokenMethod !== "GET") {
      headers["Content-Type"] = cfg.tokenContentType;

      if (cfg.tokenBodyTemplate) {
        const templateVars: HttpTemplateVariables = {
          to: "",
          toDigits: "",
          message: "",
          from: "",
          id: "",
          language: "",
          isSensitive: "false",
          projectId: "",
          projectName: "",
          acknowledgeUrl: "",
          escalateUrl: "",
          resolveUrl: "",
          statusCallbackUrl: "",
          username: cfg.username || cfg.oauth2ClientId || "",
          password: cfg.password || cfg.oauth2ClientSecret || "",
          authToken: cfg.authToken || "",
          clientId: cfg.oauth2ClientId || "",
          clientSecret: cfg.oauth2ClientSecret || "",
          scope: cfg.oauth2Scope || "",
        };
        const escapeMode: HttpTemplateEscapeMode =
          inferEscapeModeFromContentType(cfg.tokenContentType);
        body = renderTemplate(cfg.tokenBodyTemplate, templateVars, escapeMode);

        /*
         * Support login endpoints like Wazo `wazo-auth` that take HTTP Basic
         * credentials alongside a JSON body (e.g. {"backend":"wazo_user"}).
         */
        if (
          cfg.mode === "custom-login" &&
          cfg.username &&
          cfg.password &&
          !PASSWORD_TEMPLATE_VAR_PATTERN.test(cfg.tokenBodyTemplate)
        ) {
          const basic: string = Buffer.from(
            `${cfg.username}:${cfg.password}`,
            "utf8",
          ).toString("base64");
          secretsToScrub.push(basic);
          headers["Authorization"] = `Basic ${basic}`;
        }
      } else if (cfg.mode === "oauth2-client-credentials") {
        if (cfg.tokenContentType === "application/json") {
          const jsonBody: Record<string, string> = {
            grant_type: "client_credentials",
            client_id: cfg.oauth2ClientId || "",
            client_secret: cfg.oauth2ClientSecret || "",
          };
          if (cfg.oauth2Scope) {
            jsonBody["scope"] = cfg.oauth2Scope;
          }
          body = JSON.stringify(jsonBody);
        } else {
          const params: URLSearchParams = new URLSearchParams();
          params.set("grant_type", "client_credentials");
          params.set("client_id", cfg.oauth2ClientId || "");
          params.set("client_secret", cfg.oauth2ClientSecret || "");
          if (cfg.oauth2Scope) {
            params.set("scope", cfg.oauth2Scope);
          }
          body = params.toString();
        }
      } else {
        // custom-login default body when no tokenBodyTemplate is configured
        const payloadObj: Record<string, string> = {};
        if (cfg.username) {
          payloadObj["username"] = cfg.username;
        }
        if (cfg.password) {
          payloadObj["password"] = cfg.password;
        }
        if (cfg.oauth2ClientId) {
          payloadObj["client_id"] = cfg.oauth2ClientId;
        }
        if (cfg.oauth2ClientSecret) {
          payloadObj["client_secret"] = cfg.oauth2ClientSecret;
        }

        if (cfg.tokenContentType === "application/x-www-form-urlencoded") {
          const params: URLSearchParams = new URLSearchParams();
          for (const [k, v] of Object.entries(payloadObj)) {
            params.set(k, v);
          }
          body = params.toString();
        } else {
          body = JSON.stringify(payloadObj);
        }
      }
    } else if (cfg.username && cfg.password) {
      const basic: string = Buffer.from(
        `${cfg.username}:${cfg.password}`,
        "utf8",
      ).toString("base64");
      secretsToScrub.push(basic);
      headers["Authorization"] = `Basic ${basic}`;
    }

    const response: ProviderHttpResponse = await ProviderHttpClient.request({
      providerName: `${cfg.providerLabel} Token`,
      mode: "private",
      url: cfg.tokenUrl,
      method: cfg.tokenMethod,
      headers,
      body,
      timeoutMs: cfg.timeoutMs,
      slotKey: ProviderHttpClient.buildSlotKey(
        `${cfg.providerLabel}-token`,
        cacheKey,
      ),
      secretsToScrub: Array.from(new Set(secretsToScrub)),
      tls: cfg.tls,
    });

    if (response.status < 200 || response.status >= 300) {
      const scrubbedBody: string = ProviderHttpClient.scrub(
        response.bodyText,
        secretsToScrub,
      );
      const detail: string = scrubbedBody ? ` (${scrubbedBody})` : "";
      const err: BadDataException = new BadDataException(
        `${cfg.providerLabel}: Token endpoint returned HTTP ${response.status}${detail}.`,
      ).asUserError();
      (err as unknown as { statusCode?: number | undefined }).statusCode =
        response.status;
      throw err;
    }

    const mintedToken: string | undefined = extractJsonPath(
      response.bodyText,
      cfg.tokenResponseJsonPath,
    );

    if (!mintedToken) {
      throw new BadDataException(
        `${cfg.providerLabel}: Token endpoint response did not include a token at "${cfg.tokenResponseJsonPath}".`,
      ).asUserError();
    }

    const rawExpiresIn: string | undefined = extractJsonPath(
      response.bodyText,
      cfg.tokenExpiresInJsonPath,
    );
    const parsedTtlSeconds: number = rawExpiresIn ? Number(rawExpiresIn) : NaN;
    const ttlSeconds: number =
      Number.isFinite(parsedTtlSeconds) && parsedTtlSeconds > 0
        ? parsedTtlSeconds
        : DEFAULT_TOKEN_TTL_SECONDS;

    const nowMs: number = HttpTemplateTokenManager.now();
    const ttlMs: number = ttlSeconds * 1000;
    const safetyBufferMs: number = Math.min(
      TOKEN_REFRESH_SAFETY_BUFFER_MS,
      Math.floor(ttlMs / 2),
    );
    const entry: CachedTokenEntry = {
      token: mintedToken,
      expiresAtMs: nowMs + ttlMs,
      refreshAfterMs: nowMs + Math.max(0, ttlMs - safetyBufferMs),
    };

    tokenCache.set(cacheKey, entry);
    return entry;
  }
}
