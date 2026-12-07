import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import ProviderHttpClient, {
  ProviderHttpResponse,
} from "../../Utils/ProviderHttpClient";

export const PLIVO_API_BASE: string = "https://api.plivo.com/v1/Account";

export interface ParsedPlivoConfig {
  authId: string;
  authToken: string;
  fromNumber: string;
  smsPhoneNumbers: Array<string>;
  appId: string;
  callVoice: string;
}

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

export function readPlivoConfig(
  resolved: ResolvedCallAndSmsProviderConfig,
): ParsedPlivoConfig {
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
    authId: readStr(cfg, "authId"),
    authToken: readStr(sec, "authToken"),
    fromNumber: readStr(cfg, "fromNumber"),
    smsPhoneNumbers,
    appId: readStr(cfg, "appId"),
    callVoice: readStr(cfg, "callVoice") || resolved.callVoice || "",
  };
}

export function pickPlivoSmsSender(cfg: ParsedPlivoConfig, to: Phone): string {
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

export async function plivoApiRequest(data: {
  authId: string;
  authToken: string;
  method: "GET" | "POST" | "PUT" | "DELETE";
  path: string;
  body?: JSONObject | undefined;
  slotIdentifier?: string | undefined;
}): Promise<JSONObject> {
  if (!data.authId || !data.authToken) {
    throw new BadDataException(
      "Plivo: Auth ID and Auth Token are required.",
    ).asUserError();
  }

  const url: string = `${PLIVO_API_BASE}/${encodeURIComponent(data.authId)}${data.path}`;
  const basicEncoded: string = Buffer.from(
    `${data.authId}:${data.authToken}`,
    "utf8",
  ).toString("base64");

  const headers: Record<string, string> = {
    Authorization: `Basic ${basicEncoded}`,
    Accept: "application/json",
  };

  let bodyStr: string | undefined = undefined;

  if (data.body !== undefined) {
    headers["Content-Type"] = "application/json";
    bodyStr = JSON.stringify(data.body);
  }

  const response: ProviderHttpResponse = await ProviderHttpClient.request({
    providerName: "Plivo",
    mode: "public",
    url,
    method: data.method,
    headers,
    body: bodyStr,
    slotKey: ProviderHttpClient.buildSlotKey(
      "Plivo",
      data.slotIdentifier || data.authId,
    ),
    secretsToScrub: [data.authToken, basicEncoded],
  });

  if (response.status < 200 || response.status >= 300) {
    const scrubbed: string = ProviderHttpClient.scrub(response.bodyText, [
      data.authToken,
      basicEncoded,
    ]);
    const error: BadDataException = new BadDataException(
      `Plivo returned HTTP ${response.status}${scrubbed ? ` (${scrubbed})` : ""}.`,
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

export function escapePlivoXml(text: string): string {
  return (text || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}
