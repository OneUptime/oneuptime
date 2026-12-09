import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";

export const TELNYX_API_BASE_URL: string = "https://api.telnyx.com/v2";

export interface ParsedTelnyxConfig {
  apiKey: string;
  publicKey: string;
  fromNumber: string;
  smsPhoneNumbers: Array<string>;
  messagingProfileId: string;
  texmlApplicationId: string;
  connectionId: string;
  callVoice: string;
}

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export function readTelnyxConfig(
  resolved: ResolvedCallAndSmsProviderConfig,
): ParsedTelnyxConfig {
  const cfg: JSONObject = resolved.providerConfig || {};
  const sec: JSONObject = resolved.providerSecrets || {};

  const fromNumber: string = readStr(cfg, "fromNumber");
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
    apiKey: readStr(sec, "apiKey"),
    publicKey: readStr(sec, "publicKey") || readStr(cfg, "publicKey"),
    fromNumber,
    smsPhoneNumbers,
    messagingProfileId: readStr(cfg, "messagingProfileId"),
    texmlApplicationId: readStr(cfg, "texmlApplicationId"),
    connectionId: readStr(cfg, "connectionId"),
    callVoice: readStr(cfg, "callVoice") || resolved.callVoice || "",
  };
}

export function pickTelnyxSmsSender(
  cfg: ParsedTelnyxConfig,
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

  // Prefer same country calling code prefix (e.g. +1, +44, +49) when multiple numbers are configured.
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

export async function telnyxApiRequest(data: {
  apiKey: string;
  method: "GET" | "POST" | "PUT" | "DELETE";
  path: string;
  body?: JSONObject | undefined;
  slotIdentifier?: string | undefined;
}): Promise<JSONObject> {
  if (!data.apiKey) {
    throw new BadDataException("Telnyx: API Key is required.").asUserError();
  }

  const url: string = data.path.startsWith("http")
    ? data.path
    : `${TELNYX_API_BASE_URL}${data.path}`;

  const headers: Record<string, string> = {
    Authorization: `Bearer ${data.apiKey}`,
    Accept: "application/json",
  };

  let bodyStr: string | undefined = undefined;

  if (data.body !== undefined) {
    headers["Content-Type"] = "application/json";
    bodyStr = JSON.stringify(data.body);
  }

  const response: ProviderHttpResponse = await ProviderHttpClient.request({
    providerName: "Telnyx",
    mode: "public",
    url,
    method: data.method,
    headers,
    body: bodyStr,
    slotKey: ProviderHttpClient.buildSlotKey(
      "Telnyx",
      data.slotIdentifier || data.apiKey.slice(0, 12),
    ),
    secretsToScrub: [data.apiKey],
  });

  if (response.status < 200 || response.status >= 300) {
    const detail: string = parseTelnyxError(response.bodyText, [data.apiKey]);
    const error: BadDataException = new BadDataException(
      `Telnyx returned HTTP ${response.status}${detail ? `: ${detail}` : ""}.`,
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

function parseTelnyxError(bodyText: string, secrets: Array<string>): string {
  try {
    const parsed: Record<string, unknown> = JSON.parse(bodyText) as Record<
      string,
      unknown
    >;
    const errors: unknown = parsed["errors"];

    if (Array.isArray(errors) && errors.length > 0) {
      const first: Record<string, unknown> = errors[0] as Record<
        string,
        unknown
      >;
      const parts: Array<string> = [
        typeof first["code"] === "string" || typeof first["code"] === "number"
          ? String(first["code"])
          : "",
        typeof first["title"] === "string" ? first["title"] : "",
        typeof first["detail"] === "string" ? first["detail"] : "",
      ].filter(Boolean);

      if (parts.length > 0) {
        return ProviderHttpClient.scrub(parts.join(" - "), secrets);
      }
    }
  } catch {
    // Fall through to scrubbed plain text.
  }

  return ProviderHttpClient.scrub(bodyText, secrets);
}

export function escapeXml(text: string): string {
  return (text || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}
