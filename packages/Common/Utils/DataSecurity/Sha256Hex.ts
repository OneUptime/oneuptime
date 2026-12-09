import { sha256 } from "./Sha256";

/*
 * A text's SHA-256 in lowercase hex, the same digest Node's crypto gives,
 * synchronous and in plain TypeScript (Sha256): a fix's plan fingerprint
 * (Types/AutoRemediation/RemediationPlanFingerprint) and the fingerprints
 * of OneUptime AI's data-security answers, of approvals and of scrub rules
 * are worked out with it, on the server and in the Dashboard alike.
 *
 * A module of its own, which RemediationPlanFingerprint exports as well:
 * the data-security types every Dashboard page loads with its models read
 * it, and imported from the fingerprint they loaded every fix's plan with
 * it - each command, each change through an MCP server and the compensating
 * actions that undo one (#13301) - before the page could draw. Import it
 * from here.
 */

/*
 * A text's UTF-8 bytes, as Node's Buffer writes them: a lone surrogate (which
 * JSON.stringify never leaves in its text anyway) is written as U+FFFD.
 */
export function toUtf8Bytes(text: string): Uint8Array {
  const bytes: Array<number> = [];

  for (const character of text) {
    let codePoint: number = character.codePointAt(0)!;

    if (codePoint >= 0xd800 && codePoint <= 0xdfff) {
      codePoint = 0xfffd;
    }

    if (codePoint < 0x80) {
      bytes.push(codePoint);
    } else if (codePoint < 0x800) {
      bytes.push(0xc0 | (codePoint >> 6), 0x80 | (codePoint & 0x3f));
    } else if (codePoint < 0x10000) {
      bytes.push(
        0xe0 | (codePoint >> 12),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    } else {
      bytes.push(
        0xf0 | (codePoint >> 18),
        0x80 | ((codePoint >> 12) & 0x3f),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    }
  }

  return Uint8Array.from(bytes);
}

// A text's SHA-256, in lowercase hex.
export function sha256Hex(text: string): string {
  return Array.from(sha256(toUtf8Bytes(text)))
    .map((byte: number): string => {
      return byte.toString(16).padStart(2, "0");
    })
    .join("");
}
