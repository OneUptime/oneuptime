import VMwareCertificateFingerprint from "../VMware/VMwareCertificateFingerprint";

/*
 * Canonical SHA-256 fingerprint handling for BOTH:
 *
 *   - TLS X.509 certificates (WinRM HTTPS, Redfish): "AB:CD:...",
 *     "SHA256 Fingerprint=AB:CD:...", or bare 64-character hex.
 *   - OpenSSH host keys (SSH): "SHA256:<43-char base64>" (what `ssh-keygen -lf`
 *     prints) as well as hex colon-separated SHA-256 digests.
 *
 * Both represent a 32-byte SHA-256 digest and are stored in one canonical form:
 * 32 upper-case hex pairs joined by colons ("AB:CD:...").
 */

const SHA256_BYTE_LENGTH: number = 32;
const OPENSSH_SHA256_PREFIX: RegExp = /^SHA256:([A-Za-z0-9+/]{43,44}=?)$/;
const TRAILING_EQUALS: RegExp = /[=]+$/;

function bytesToHexColon(bytes: Uint8Array): string {
  const pairs: Array<string> = [];

  for (let i: number = 0; i < bytes.length; i++) {
    pairs.push(bytes[i]!.toString(16).toUpperCase().padStart(2, "0"));
  }

  return pairs.join(":");
}

function hexColonToBytes(canonical: string): Uint8Array | null {
  const parts: Array<string> = canonical.split(":");

  if (parts.length !== SHA256_BYTE_LENGTH) {
    return null;
  }

  const out: Uint8Array = new Uint8Array(SHA256_BYTE_LENGTH);

  for (let i: number = 0; i < SHA256_BYTE_LENGTH; i++) {
    const parsed: number = parseInt(parts[i]!, 16);

    if (Number.isNaN(parsed) || parsed < 0 || parsed > 255) {
      return null;
    }

    out[i] = parsed;
  }

  return out;
}

function decodeBase64(b64: string): Uint8Array | null {
  const padded: string =
    b64.length % 4 === 0 ? b64 : b64 + "=".repeat(4 - (b64.length % 4));

  if (typeof Buffer !== "undefined") {
    const buf: Buffer = Buffer.from(padded, "base64");
    return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  }

  if (typeof atob === "function") {
    const binary: string = atob(padded);
    const bytes: Uint8Array = new Uint8Array(binary.length);

    for (let i: number = 0; i < binary.length; i++) {
      bytes[i] = binary.charCodeAt(i);
    }

    return bytes;
  }

  return null;
}

function encodeBase64NoPad(bytes: Uint8Array): string {
  if (typeof Buffer !== "undefined") {
    return Buffer.from(bytes).toString("base64").replace(TRAILING_EQUALS, "");
  }

  let binary: string = "";

  for (let i: number = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]!);
  }

  return btoa(binary).replace(TRAILING_EQUALS, "");
}

export default class HostIdentityFingerprint {
  /*
   * Normalizes a TLS SHA-256 fingerprint or an OpenSSH "SHA256:<base64>"
   * host-key fingerprint into canonical 32 upper-case colon-separated hex pairs,
   * or returns null when the input is not a valid SHA-256 digest.
   */
  public static normalize(input: string | null | undefined): string | null {
    const trimmed: string = (input || "").trim();

    if (!trimmed) {
      return null;
    }

    // OpenSSH prints "SHA256:<base64>" (no trailing "=").
    const sshMatch: RegExpMatchArray | null = trimmed.match(
      OPENSSH_SHA256_PREFIX,
    );

    if (sshMatch && sshMatch[1]) {
      const decoded: Uint8Array | null = decodeBase64(sshMatch[1]);

      if (decoded && decoded.length === SHA256_BYTE_LENGTH) {
        return bytesToHexColon(decoded);
      }

      return null;
    }

    return VMwareCertificateFingerprint.normalize(trimmed);
  }

  public static isValid(input: string | null | undefined): boolean {
    return HostIdentityFingerprint.normalize(input) !== null;
  }

  public static areEqual(
    first: string | null | undefined,
    second: string | null | undefined,
  ): boolean {
    const a: string | null = HostIdentityFingerprint.normalize(first);
    const b: string | null = HostIdentityFingerprint.normalize(second);

    return a !== null && a === b;
  }

  /*
   * Formats a valid SHA-256 fingerprint in OpenSSH's "SHA256:<base64>" form
   * so Linux operators can compare it directly against `ssh-keygen -lf`.
   */
  public static toSshDisplay(input: string | null | undefined): string | null {
    const canonical: string | null = HostIdentityFingerprint.normalize(input);

    if (!canonical) {
      return null;
    }

    const bytes: Uint8Array | null = hexColonToBytes(canonical);

    if (!bytes) {
      return null;
    }

    return `SHA256:${encodeBase64NoPad(bytes)}`;
  }
}
