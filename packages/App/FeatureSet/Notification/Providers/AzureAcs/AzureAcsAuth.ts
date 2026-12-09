import crypto from "crypto";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";

/*
 * PURE-NODE AZURE COMMUNICATION SERVICES (ACS) HMAC-SHA256 AUTHENTICATION.
 *
 * Implements the official ACS REST signing scheme:
 *   x-ms-content-sha256 = Base64(SHA-256(body))
 *   x-ms-date           = RFC 1123 UTC timestamp
 *   stringToSign        = `${METHOD}\n${pathAndQuery}\n${xMsDate};${host};${contentHash}`
 *   signature           = Base64(HMAC-SHA256(Base64Decode(accessKey), stringToSign))
 *   Authorization       = `HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature=${signature}`
 *
 * Supports Azure Commercial (*.communication.azure.com), Azure US Government
 * (*.communication.azure.us), and Azure China (*.communication.azure.cn).
 */

const ALLOWED_ACS_HOST_SUFFIXES: ReadonlyArray<string> = [
  ".communication.azure.com",
  ".communication.azure.us",
  ".communication.azure.cn",
  ".communication.microsoft.scloud",
  ".communication.eaglex.ic.gov",
];

export interface ParsedAzureAcsConfig {
  endpoint: string;
  accessKey: string;
  webhookSecret: string;
  fromNumber: string;
  smsPhoneNumbers: Array<string>;
  cognitiveServicesEndpoint: string;
  callVoice: string;
}

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export function isValidAzureAcsEndpoint(rawEndpoint: string): boolean {
  try {
    const parsed: globalThis.URL = new globalThis.URL(rawEndpoint);

    if (parsed.protocol !== "https:") {
      return false;
    }

    const host: string = parsed.hostname.toLowerCase();
    return ALLOWED_ACS_HOST_SUFFIXES.some((suffix: string): boolean => {
      return host.endsWith(suffix) && host.length > suffix.length;
    });
  } catch {
    return false;
  }
}

export function readAzureAcsConfig(
  resolved: ResolvedCallAndSmsProviderConfig,
): ParsedAzureAcsConfig {
  const cfg: JSONObject = resolved.providerConfig || {};
  const sec: JSONObject = resolved.providerSecrets || {};

  const rawSmsNumbers: string = readStr(cfg, "smsPhoneNumbers");
  const smsPhoneNumbers: Array<string> = rawSmsNumbers
    ? rawSmsNumbers
        .split(",")
        .map((s: string): string => {
          return s.trim();
        })
        .filter((s: string): boolean => {
          return s.length > 0;
        })
    : [];

  return {
    endpoint: readStr(cfg, "endpoint").replace(/\/+$/, ""),
    accessKey: readStr(sec, "accessKey"),
    webhookSecret: readStr(sec, "webhookSecret"),
    fromNumber: readStr(cfg, "fromNumber"),
    smsPhoneNumbers,
    cognitiveServicesEndpoint: readStr(
      cfg,
      "cognitiveServicesEndpoint",
    ).replace(/\/+$/, ""),
    callVoice: readStr(cfg, "callVoice") || resolved.callVoice || "",
  };
}

export function pickAzureAcsSmsSender(
  cfg: ParsedAzureAcsConfig,
  to: Phone,
): string {
  const candidates: Array<string> = [...cfg.smsPhoneNumbers];

  if (cfg.fromNumber && !candidates.includes(cfg.fromNumber)) {
    candidates.push(cfg.fromNumber);
  }

  if (candidates.length === 0) {
    return "";
  }

  const toStr: string = to.toString();

  for (const num of candidates) {
    if (
      num.startsWith("+") &&
      toStr.startsWith("+") &&
      num.slice(0, 3) === toStr.slice(0, 3)
    ) {
      return num;
    }
  }

  return candidates[0]!;
}

export function signAzureAcsRequest(data: {
  method: "GET" | "POST" | "PUT" | "DELETE";
  url: string;
  body: string;
  accessKey: string;
  date?: Date | undefined;
}): {
  headers: Record<string, string>;
  stringToSign: string;
  signature: string;
} {
  const parsed: globalThis.URL = new globalThis.URL(data.url);
  const host: string = parsed.host;
  const pathAndQuery: string = `${parsed.pathname}${parsed.search}`;
  const xMsDate: string = (data.date || new Date()).toUTCString();
  const contentHash: string = crypto
    .createHash("sha256")
    .update(data.body, "utf8")
    .digest("base64");

  const stringToSign: string = `${data.method.toUpperCase()}\n${pathAndQuery}\n${xMsDate};${host};${contentHash}`;
  const keyBuf: Buffer = Buffer.from(data.accessKey, "base64");
  const signature: string = crypto
    .createHmac("sha256", keyBuf)
    .update(stringToSign, "utf8")
    .digest("base64");

  const headers: Record<string, string> = {
    "x-ms-date": xMsDate,
    "x-ms-content-sha256": contentHash,
    Authorization: `HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature=${signature}`,
  };

  return { headers, stringToSign, signature };
}

export async function azureAcsApiRequest(data: {
  endpoint: string;
  accessKey: string;
  method: "GET" | "POST" | "PUT" | "DELETE";
  pathAndQuery: string;
  body?: JSONObject | undefined;
  slotIdentifier?: string | undefined;
}): Promise<JSONObject> {
  if (!data.endpoint || !isValidAzureAcsEndpoint(data.endpoint)) {
    throw new BadDataException(
      "Azure Communication Services: Endpoint must be a valid https://*.communication.azure.com (or Azure Government *.communication.azure.us) URL.",
    ).asUserError();
  }

  if (!data.accessKey) {
    throw new BadDataException(
      "Azure Communication Services: Access Key is required.",
    ).asUserError();
  }

  const url: string = `${data.endpoint.replace(/\/+$/, "")}${data.pathAndQuery}`;
  const bodyStr: string =
    data.body !== undefined ? JSON.stringify(data.body) : "";
  const signed: {
    headers: Record<string, string>;
    stringToSign: string;
    signature: string;
  } = signAzureAcsRequest({
    method: data.method,
    url,
    body: bodyStr,
    accessKey: data.accessKey,
  });

  const headers: Record<string, string> = {
    ...signed.headers,
    Accept: "application/json",
  };

  if (data.body !== undefined) {
    headers["Content-Type"] = "application/json";
  }

  const response: ProviderHttpResponse = await ProviderHttpClient.request({
    providerName: "Azure Communication Services",
    mode: "public",
    url,
    method: data.method,
    headers,
    body: data.body !== undefined ? bodyStr : undefined,
    slotKey: ProviderHttpClient.buildSlotKey(
      "AzureAcs",
      data.slotIdentifier || data.endpoint,
    ),
    secretsToScrub: [data.accessKey, signed.signature],
  });

  if (response.status < 200 || response.status >= 300) {
    const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
      data.accessKey,
      signed.signature,
    ]);
    const error: BadDataException = new BadDataException(
      `Azure Communication Services returned HTTP ${response.status}${scrubbed ? ` (${scrubbed})` : ""}.`,
    ).asUserError();
    (error as unknown as { statusCode?: number | undefined }).statusCode =
      response.status;
    throw error;
  }

  try {
    return (JSON.parse(response.bodyText || "{}") || {}) as JSONObject;
  } catch {
    return {};
  }
}
