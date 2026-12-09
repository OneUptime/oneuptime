import crypto from "crypto";
import {
  ResolvedCallAndSmsProviderConfig,
  SinchRegion,
  VALID_SINCH_REGIONS,
} from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";

/*
 * PURE-NODE SINCH REGIONAL ENDPOINTS & VOICE HMAC-SHA256 SIGNING.
 *
 * Sinch SMS REST API uses Bearer token auth on regional hosts:
 *   https://{us|eu|au|br|ca}.sms.api.sinch.com/xms/v1/{servicePlanId}/batches
 *
 * Sinch Voice Calling API uses Application HMAC-SHA256 signing:
 *   contentMd5   = Base64(MD5(utf8Body))
 *   stringToSign = `${METHOD}\n${contentMd5}\n${contentType}\nx-timestamp:${isoTimestamp}\n${path}`
 *   signature    = Base64(HMAC-SHA256(Base64Decode(applicationSecret), stringToSign))
 *   Authorization: Application ${applicationKey}:${signature}
 */

export interface ParsedSinchConfig {
  region: SinchRegion;
  servicePlanId: string;
  apiToken: string;
  applicationKey: string;
  applicationSecret: string;
  fromNumber: string;
  smsFrom: string;
  callVoice: string;
}

const VOICE_HOST_BY_REGION: Readonly<Record<SinchRegion, string>> = {
  us: "https://calling-use1.api.sinch.com",
  eu: "https://calling-euc1.api.sinch.com",
  au: "https://calling-apse2.api.sinch.com",
  br: "https://calling-sae1.api.sinch.com",
  ca: "https://calling-use1.api.sinch.com",
};

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export function normalizeSinchRegion(raw: string | undefined): SinchRegion {
  const lower: string = (raw || "us").trim().toLowerCase();

  if ((VALID_SINCH_REGIONS as ReadonlyArray<string>).includes(lower)) {
    return lower as SinchRegion;
  }

  throw new BadDataException(
    `Sinch: Region must be one of ${VALID_SINCH_REGIONS.join(", ")}.`,
  ).asUserError();
}

export function getSinchSmsBaseUrl(region: SinchRegion): string {
  return `https://${region}.sms.api.sinch.com`;
}

export function getSinchVoiceBaseUrl(region: SinchRegion): string {
  return VOICE_HOST_BY_REGION[region];
}

export function readSinchConfig(
  resolved: ResolvedCallAndSmsProviderConfig,
): ParsedSinchConfig {
  const cfg: JSONObject = resolved.providerConfig || {};
  const sec: JSONObject = resolved.providerSecrets || {};

  return {
    region: normalizeSinchRegion(readStr(cfg, "region") || "us"),
    servicePlanId: readStr(cfg, "servicePlanId"),
    apiToken: readStr(sec, "apiToken"),
    applicationKey: readStr(cfg, "applicationKey"),
    applicationSecret: readStr(sec, "applicationSecret"),
    fromNumber: readStr(cfg, "fromNumber"),
    smsFrom: readStr(cfg, "smsFrom"),
    callVoice: readStr(cfg, "callVoice") || resolved.callVoice || "",
  };
}

export function signSinchVoiceRequest(data: {
  method: "GET" | "POST" | "PUT" | "DELETE";
  path: string;
  body: string;
  contentType: string;
  applicationKey: string;
  applicationSecret: string;
  date?: Date | undefined;
}): {
  headers: Record<string, string>;
  signature: string;
  timestamp: string;
} {
  const timestamp: string = (data.date || new Date()).toISOString();
  const contentMd5: string = data.body
    ? crypto.createHash("md5").update(data.body, "utf8").digest("base64")
    : "";
  const canonical: string = [
    data.method.toUpperCase(),
    contentMd5,
    data.contentType,
    `x-timestamp:${timestamp}`,
    data.path,
  ].join("\n");

  const secretBytes: Buffer = Buffer.from(data.applicationSecret, "base64");
  const signature: string = crypto
    .createHmac("sha256", secretBytes)
    .update(canonical, "utf8")
    .digest("base64");

  return {
    headers: {
      "Content-Type": data.contentType,
      "x-timestamp": timestamp,
      Authorization: `Application ${data.applicationKey}:${signature}`,
    },
    signature,
    timestamp,
  };
}

export function verifySinchVoiceCallbackSignature(data: {
  method: "POST";
  path: string;
  rawBody: string;
  contentType: string;
  timestampHeader: string | undefined;
  authorizationHeader: string | undefined;
  applicationKey: string;
  applicationSecret: string;
}): boolean {
  const auth: string = (data.authorizationHeader || "").trim();
  const ts: string = (data.timestampHeader || "").trim();

  if (!auth.startsWith("Application ") || !ts) {
    return false;
  }

  const credPart: string = auth.slice("Application ".length).trim();
  const colonIdx: number = credPart.indexOf(":");

  if (colonIdx <= 0) {
    return false;
  }

  const keyFromHeader: string = credPart.slice(0, colonIdx);
  const sigFromHeader: string = credPart.slice(colonIdx + 1);

  if (keyFromHeader !== data.applicationKey) {
    return false;
  }

  const contentMd5: string = data.rawBody
    ? crypto.createHash("md5").update(data.rawBody, "utf8").digest("base64")
    : "";
  const canonical: string = [
    data.method,
    contentMd5,
    data.contentType,
    `x-timestamp:${ts}`,
    data.path,
  ].join("\n");

  const secretBytes: Buffer = Buffer.from(data.applicationSecret, "base64");
  const expectedSig: string = crypto
    .createHmac("sha256", secretBytes)
    .update(canonical, "utf8")
    .digest("base64");

  const aBuf: Buffer = Buffer.from(sigFromHeader, "utf8");
  const bBuf: Buffer = Buffer.from(expectedSig, "utf8");

  return aBuf.length === bBuf.length && crypto.timingSafeEqual(aBuf, bBuf);
}
