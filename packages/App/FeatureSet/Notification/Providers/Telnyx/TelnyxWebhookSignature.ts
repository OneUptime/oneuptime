import crypto from "crypto";

/*
 * PURE-NODE TELNYX WEBHOOK Ed25519 SIGNATURE VERIFIER (zero vendor SDK).
 *
 * Telnyx signs webhooks using Ed25519 over `${timestamp}|${rawBody}` and sends:
 *   telnyx-signature-ed25519: <base64 64-byte signature>
 *   telnyx-timestamp:         <unix epoch seconds>
 *
 * Supports BOTH raw 32-byte Base64 public keys (as shown in the Telnyx Mission
 * Control Portal) and PEM-encoded SPKI Ed25519 public keys.
 */

// RFC 8410 DER SPKI header for 32-byte Ed25519 public keys (OID 1.3.101.112).
const ED25519_SPKI_PREFIX: Buffer = Buffer.from(
  "302a300506032b6570032100",
  "hex",
);

const DEFAULT_MAX_SKEW_SECONDS: number = 300;

export function parseTelnyxEd25519PublicKey(
  rawKey: string,
): crypto.KeyObject | null {
  const trimmed: string = (rawKey || "").trim();

  if (!trimmed) {
    return null;
  }

  try {
    if (trimmed.includes("BEGIN PUBLIC KEY")) {
      return crypto.createPublicKey(trimmed);
    }

    const decoded: Buffer = Buffer.from(trimmed, "base64");

    if (decoded.length === 32) {
      const spkiDer: Buffer = Buffer.concat([ED25519_SPKI_PREFIX, decoded]);
      return crypto.createPublicKey({
        key: spkiDer,
        format: "der",
        type: "spki",
      });
    }

    if (decoded.length === 44) {
      return crypto.createPublicKey({
        key: decoded,
        format: "der",
        type: "spki",
      });
    }

    return null;
  } catch {
    return null;
  }
}

export function verifyTelnyxWebhookSignature(data: {
  rawBody: string;
  signatureBase64: string | undefined;
  timestampHeader: string | undefined;
  publicKey: string;
  maxSkewSeconds?: number | undefined;
  nowEpochSeconds?: number | undefined;
}): boolean {
  const sigStr: string = (data.signatureBase64 || "").trim();
  const tsStr: string = (data.timestampHeader || "").trim();

  if (!sigStr || !tsStr) {
    return false;
  }

  const tsNum: number = Number(tsStr);

  if (!Number.isFinite(tsNum) || tsNum <= 0) {
    return false;
  }

  const nowSec: number = data.nowEpochSeconds ?? Math.floor(Date.now() / 1000);
  const maxSkew: number = data.maxSkewSeconds ?? DEFAULT_MAX_SKEW_SECONDS;

  if (Math.abs(nowSec - tsNum) > maxSkew) {
    return false;
  }

  const keyObj: crypto.KeyObject | null = parseTelnyxEd25519PublicKey(
    data.publicKey,
  );

  if (!keyObj) {
    return false;
  }

  try {
    const sigBuf: Buffer = Buffer.from(sigStr, "base64");

    if (sigBuf.length !== 64) {
      return false;
    }

    const signedPayload: Buffer = Buffer.from(
      `${tsStr}|${data.rawBody}`,
      "utf8",
    );
    return crypto.verify(null, signedPayload, keyObj, sigBuf);
  } catch {
    return false;
  }
}
