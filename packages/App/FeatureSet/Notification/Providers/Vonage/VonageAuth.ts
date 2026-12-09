import crypto from "crypto";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";

/*
 * PURE-NODE VONAGE / NEXMO AUTHENTICATION & WEBHOOK VERIFICATION.
 *
 * - RS256 JWT generation for Vonage Voice API v1 & Messages API v1
 *   (application_id + RSA private key PEM).
 * - HS256 JWT verification for Vonage signed webhooks (signatureSecret +
 *   optional payload_hash SHA-256 verification).
 */

export interface ParsedVonageConfig {
  apiKey: string;
  apiSecret: string;
  applicationId: string;
  privateKeyPem: string;
  signatureSecret: string;
  fromNumber: string;
  smsFrom: string;
  callVoice: string;
}

function readStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val.trim() : "";
}

function readRawStr(obj: JSONObject | undefined, key: string): string {
  if (!obj) {
    return "";
  }

  const val: unknown = obj[key];
  return typeof val === "string" ? val : "";
}

export function normalizePem(raw: string): string {
  const trimmed: string = (raw || "").trim();

  if (!trimmed) {
    return "";
  }

  // Handle single-line env var PEMs with literal "\n" escapes.
  return trimmed.includes("\\n") ? trimmed.replace(/\\n/g, "\n") : trimmed;
}

export function readVonageConfig(
  resolved: ResolvedCallAndSmsProviderConfig,
): ParsedVonageConfig {
  const cfg: JSONObject = resolved.providerConfig || {};
  const sec: JSONObject = resolved.providerSecrets || {};

  const rawPrivateKey: string =
    readRawStr(sec, "privateKey") || readRawStr(sec, "privateKeyPem");

  return {
    apiKey: readStr(cfg, "apiKey"),
    apiSecret: readStr(sec, "apiSecret"),
    applicationId: readStr(cfg, "applicationId"),
    privateKeyPem: normalizePem(rawPrivateKey),
    signatureSecret: readStr(sec, "signatureSecret"),
    fromNumber: readStr(cfg, "fromNumber"),
    smsFrom: readStr(cfg, "smsFrom"),
    callVoice: readStr(cfg, "callVoice") || resolved.callVoice || "",
  };
}

export function stripLeadingPlus(phone: string): string {
  const trimmed: string = (phone || "").trim();
  return trimmed.startsWith("+") ? trimmed.slice(1) : trimmed;
}

function base64UrlEncode(input: Buffer | string): string {
  const buf: Buffer =
    typeof input === "string" ? Buffer.from(input, "utf8") : input;
  return buf
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/[=]+$/g, "");
}

function base64UrlDecode(input: string): Buffer {
  const padded: string = input
    .replace(/-/g, "+")
    .replace(/_/g, "/")
    .padEnd(Math.ceil(input.length / 4) * 4, "=");
  return Buffer.from(padded, "base64");
}

export function signVonageJwt(data: {
  applicationId: string;
  privateKeyPem: string;
  nowEpochSeconds?: number | undefined;
  ttlSeconds?: number | undefined;
}): string {
  if (!data.applicationId || !data.privateKeyPem) {
    throw new BadDataException(
      "Vonage: Application ID and Private Key are required to sign JWT.",
    ).asUserError();
  }

  const iat: number = data.nowEpochSeconds ?? Math.floor(Date.now() / 1000);
  const exp: number = iat + (data.ttlSeconds ?? 900);

  const headerSegment: string = base64UrlEncode(
    JSON.stringify({ alg: "RS256", typ: "JWT" }),
  );
  const payloadSegment: string = base64UrlEncode(
    JSON.stringify({
      application_id: data.applicationId,
      iat,
      exp,
      jti: crypto.randomUUID(),
    }),
  );

  const signingInput: string = `${headerSegment}.${payloadSegment}`;

  try {
    const sig: Buffer = crypto.sign(
      "RSA-SHA256",
      Buffer.from(signingInput, "utf8"),
      data.privateKeyPem,
    );
    return `${signingInput}.${base64UrlEncode(sig)}`;
  } catch (err: unknown) {
    const msg: string = err instanceof Error ? err.message : String(err);
    throw new BadDataException(
      `Vonage: Failed to sign RS256 JWT (${msg}).`,
    ).asUserError();
  }
}

export function verifyVonageWebhookJwt(data: {
  authorizationHeader: string | undefined;
  signatureSecret: string;
  rawBody?: string | undefined;
  nowEpochSeconds?: number | undefined;
}): boolean {
  const secret: string = (data.signatureSecret || "").trim();
  const header: string = (data.authorizationHeader || "").trim();

  if (!secret || !header) {
    return false;
  }

  const token: string = header.toLowerCase().startsWith("bearer ")
    ? header.slice(7).trim()
    : header;
  const parts: Array<string> = token.split(".");

  if (parts.length !== 3) {
    return false;
  }

  const [headerB64, payloadB64, sigB64] = parts as [string, string, string];

  try {
    const headerObj: Record<string, unknown> = JSON.parse(
      base64UrlDecode(headerB64).toString("utf8"),
    ) as Record<string, unknown>;

    if (headerObj["alg"] !== "HS256") {
      return false;
    }

    const expectedSig: Buffer = crypto
      .createHmac("sha256", secret)
      .update(`${headerB64}.${payloadB64}`, "utf8")
      .digest();
    const receivedSig: Buffer = base64UrlDecode(sigB64);

    if (
      receivedSig.length !== expectedSig.length ||
      !crypto.timingSafeEqual(receivedSig, expectedSig)
    ) {
      return false;
    }

    const claims: Record<string, unknown> = JSON.parse(
      base64UrlDecode(payloadB64).toString("utf8"),
    ) as Record<string, unknown>;
    const nowSec: number =
      data.nowEpochSeconds ?? Math.floor(Date.now() / 1000);

    if (typeof claims["exp"] === "number" && claims["exp"] < nowSec - 30) {
      return false;
    }

    if (
      typeof claims["payload_hash"] === "string" &&
      data.rawBody !== undefined
    ) {
      const actualHash: string = crypto
        .createHash("sha256")
        .update(data.rawBody, "utf8")
        .digest("hex");
      const claimedHash: string = claims["payload_hash"].trim().toLowerCase();

      if (
        actualHash.length !== claimedHash.length ||
        !crypto.timingSafeEqual(
          Buffer.from(actualHash, "utf8"),
          Buffer.from(claimedHash, "utf8"),
        )
      ) {
        return false;
      }
    }

    return true;
  } catch {
    return false;
  }
}
