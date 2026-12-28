import crypto from "crypto";
import { TotpAlgorithm, TotpParameters } from "./TotpParameters";

/*
 * RFC 6238 / RFC 4226 time-based one-time password generation using Node's
 * built-in crypto module (zero external dependencies).
 */

export const TOTP_MINIMUM_VALIDITY_IN_MS: number = 5000;

const BASE32_ALPHABET: string = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

function decodeBase32(encoded: string): Buffer {
  const cleaned: string = encoded
    .replace(/[\s-]+/g, "")
    .toUpperCase()
    .replace(/[=]+$/, "");
  const bytes: Array<number> = [];
  let bits: number = 0;
  let value: number = 0;

  for (let index: number = 0; index < cleaned.length; index++) {
    const idx: number = BASE32_ALPHABET.indexOf(cleaned.charAt(index));

    if (idx === -1) {
      throw new Error(`Invalid Base32 character: ${cleaned.charAt(index)}`);
    }

    value = (value << 5) | idx;
    bits += 5;

    if (bits >= 8) {
      bytes.push((value >>> (bits - 8)) & 0xff);
      bits -= 8;
    }
  }

  return Buffer.from(bytes);
}

function hmacAlgorithmFor(algorithm: TotpAlgorithm): string {
  switch (algorithm) {
    case TotpAlgorithm.SHA256:
      return "sha256";
    case TotpAlgorithm.SHA512:
      return "sha512";
    case TotpAlgorithm.SHA1:
    default:
      return "sha1";
  }
}

// The code of the period a moment falls in (RFC 6238).
export function generateTotpCode(
  parameters: TotpParameters,
  atInMs: number,
): string {
  const counter: bigint = BigInt(
    Math.floor(atInMs / 1000 / parameters.periodInSeconds),
  );
  const counterBuffer: Buffer = Buffer.alloc(8);
  counterBuffer.writeBigUInt64BE(counter, 0);

  const key: Buffer = decodeBase32(parameters.secret);
  const digest: Buffer = crypto
    .createHmac(hmacAlgorithmFor(parameters.algorithm), key)
    .update(counterBuffer)
    .digest();

  const offset: number = digest[digest.length - 1]! & 0x0f;
  const binary: number =
    ((digest[offset]! & 0x7f) << 24) |
    ((digest[offset + 1]! & 0xff) << 16) |
    ((digest[offset + 2]! & 0xff) << 8) |
    (digest[offset + 3]! & 0xff);

  const modulus: number = 10 ** parameters.digits;
  return String(binary % modulus).padStart(parameters.digits, "0");
}

export function getTotpMinimumValidityInMs(periodInSeconds: number): number {
  return Math.min(
    TOTP_MINIMUM_VALIDITY_IN_MS,
    Math.floor((periodInSeconds * 1000) / 3),
  );
}

/*
 * How long to wait, at a moment, before the code handed out would still
 * have its minimum validity left: nothing while the current code has
 * enough time, the rest of its period when it is about to expire.
 */
export function getTotpWaitInMs(
  parameters: TotpParameters,
  atInMs: number,
): number {
  const periodInMs: number = parameters.periodInSeconds * 1000;
  const remainingInMs: number = periodInMs - (atInMs % periodInMs);

  return remainingInMs < getTotpMinimumValidityInMs(parameters.periodInSeconds)
    ? remainingInMs
    : 0;
}
