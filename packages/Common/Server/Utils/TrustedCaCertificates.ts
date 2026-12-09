import { X509Certificate } from "crypto";
import fs from "fs";
import {
  InstallationHealthTrustedCaCertificate,
  InstallationHealthTrustedCaCertificates,
} from "../../Types/InstallationHealth/TrustedCaCertificatesHealth";

/*
 * THE CERTIFICATE AUTHORITIES OF YOUR OWN THAT ONEUPTIME TRUSTS (#12974).
 *
 * Node.js trusts the public certificate authorities, and the ones in the PEM
 * file NODE_EXTRA_CA_CERTS names besides: Docker Compose points it at the
 * file TRUSTED_CA_CERTIFICATES_FILE names in config.env, and the Helm chart
 * at ssl.trustedCaBundle. Node.js reads the file once, when it starts, and
 * says nothing when it holds no certificate.
 *
 * This reads the same file the same way: each certificate's subject, issuer,
 * expiry and fingerprint, never the file's contents, for Admin Health and the
 * support bundle; and each certificate itself, for the probe to hand its
 * synthetic monitors' browsers, which read no NODE_EXTRA_CA_CERTS.
 */

export const NODE_EXTRA_CA_CERTS: string = "NODE_EXTRA_CA_CERTS";

const MILLISECONDS_IN_A_DAY: number = 24 * 60 * 60 * 1000;

// Each certificate of a PEM file, as OpenSSL finds them: other blocks are skipped.
const PEM_CERTIFICATE: RegExp =
  /-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+?-----END CERTIFICATE-----/g;

export enum TrustedCaCertificatesProblem {
  // The file could not be read: Node.js then trusts none of it.
  Unreadable = "unreadable",
  // The file holds no certificate Node.js can read.
  NoCertificates = "no-certificates",
}

export interface TrustedCaCertificate {
  // As OpenSSL writes it, one attribute a line joined with ", ": "CN=Example Root CA, O=Example".
  subject: string;
  issuer: string;
  // ISO 8601.
  validFrom: string;
  expiresAt: string;
  // Whole days left, rounded down; below 0 once it has expired.
  daysUntilExpiry: number;
  // Its SHA-256 fingerprint, as OpenSSL shows it (AB:CD:...).
  fingerprint: string;
  // Whether it is a certificate authority (basicConstraints CA:TRUE), not a server's own.
  isCertificateAuthority: boolean;
}

export interface TrustedCaCertificatesSummary {
  // Whether NODE_EXTRA_CA_CERTS names a file at all.
  isSet: boolean;
  // The file it names, or null.
  file: string | null;
  // What it holds, in the file's order. Empty when it could not be read.
  certificates: Array<TrustedCaCertificate>;
  // Blocks between BEGIN and END CERTIFICATE that are not a certificate Node.js can read.
  unreadableBlocks: number;
  problem: TrustedCaCertificatesProblem | null;
  // Why the file could not be read: the error's code, such as ENOENT or EISDIR, never its contents.
  reason: string | null;
}

export default class TrustedCaCertificates {
  /**
   * The certificates of a PEM bundle, in order, and how many blocks marked
   * as certificates could not be read as one.
   */
  public static parse(pem: string): {
    certificates: Array<X509Certificate>;
    unreadableBlocks: number;
  } {
    const certificates: Array<X509Certificate> = [];
    let unreadableBlocks: number = 0;

    for (const block of String(pem).match(PEM_CERTIFICATE) || []) {
      try {
        certificates.push(new X509Certificate(block));
      } catch {
        unreadableBlocks++;
      }
    }

    return { certificates, unreadableBlocks };
  }

  // What Admin Health and the support bundle say of one: never its contents.
  public static describe(
    certificate: X509Certificate,
    now: Date,
  ): TrustedCaCertificate {
    const expiresAt: Date = new Date(certificate.validTo);

    return {
      subject: TrustedCaCertificates.oneLine(certificate.subject),
      issuer: TrustedCaCertificates.oneLine(certificate.issuer),
      validFrom: new Date(certificate.validFrom).toISOString(),
      expiresAt: expiresAt.toISOString(),
      daysUntilExpiry: Math.floor(
        (expiresAt.getTime() - now.getTime()) / MILLISECONDS_IN_A_DAY,
      ),
      fingerprint: certificate.fingerprint256,
      isCertificateAuthority: certificate.ca,
    };
  }

  /**
   * The file NODE_EXTRA_CA_CERTS names and what it holds. Never throws: a
   * file that cannot be read is said so, with the error's code.
   */
  public static read(data?: {
    env?: NodeJS.ProcessEnv | undefined;
    now?: Date | undefined;
    readFile?: ((file: string) => string) | undefined;
  }): TrustedCaCertificatesSummary {
    const env: NodeJS.ProcessEnv = data?.env || process.env;
    const file: string = (env[NODE_EXTRA_CA_CERTS] || "").trim();

    if (!file) {
      return {
        isSet: false,
        file: null,
        certificates: [],
        unreadableBlocks: 0,
        problem: null,
        reason: null,
      };
    }

    let pem: string;

    try {
      pem = (
        data?.readFile ||
        ((path: string): string => {
          return fs.readFileSync(path, "utf8");
        })
      )(file);
    } catch (error: unknown) {
      return {
        isSet: true,
        file: file,
        certificates: [],
        unreadableBlocks: 0,
        problem: TrustedCaCertificatesProblem.Unreadable,
        reason: TrustedCaCertificates.reasonOf(error),
      };
    }

    const now: Date = data?.now || new Date();
    const parsed: {
      certificates: Array<X509Certificate>;
      unreadableBlocks: number;
    } = TrustedCaCertificates.parse(pem);

    return {
      isSet: true,
      file: file,
      certificates: parsed.certificates.map(
        (certificate: X509Certificate): TrustedCaCertificate => {
          return TrustedCaCertificates.describe(certificate, now);
        },
      ),
      unreadableBlocks: parsed.unreadableBlocks,
      problem:
        parsed.certificates.length === 0
          ? TrustedCaCertificatesProblem.NoCertificates
          : null,
      reason: null,
    };
  }

  /**
   * What Admin Health judges (InstallationHealth's runtime config): each
   * certificate's subject, expiry and fingerprint, and why the file could
   * not be used. Undefined where NODE_EXTRA_CA_CERTS names no file.
   */
  public static readForHealth(data?: {
    env?: NodeJS.ProcessEnv | undefined;
    now?: Date | undefined;
  }): InstallationHealthTrustedCaCertificates | undefined {
    const summary: TrustedCaCertificatesSummary =
      TrustedCaCertificates.read(data);

    if (!summary.isSet) {
      return undefined;
    }

    return {
      certificates: summary.certificates.map(
        (
          certificate: TrustedCaCertificate,
        ): InstallationHealthTrustedCaCertificate => {
          return {
            subject: certificate.subject,
            expiresAt: certificate.expiresAt,
            daysUntilExpiry: certificate.daysUntilExpiry,
            fingerprint: certificate.fingerprint,
          };
        },
      ),
      problem: summary.problem,
      reason: summary.reason,
    };
  }

  // "CN=Example Root CA\nO=Example" as "CN=Example Root CA, O=Example".
  private static oneLine(name: string): string {
    return String(name || "")
      .split("\n")
      .map((part: string): string => {
        return part.trim();
      })
      .filter(Boolean)
      .join(", ");
  }

  private static reasonOf(error: unknown): string {
    const code: unknown = (error as { code?: unknown } | null)?.code;

    if (typeof code === "string" && code) {
      return code;
    }

    return error instanceof Error ? error.name : "unknown";
  }
}
