import net from "net";
import { DatabaseHost, DatabaseSslCa } from "../../EnvironmentConfig";

/*
 * WHEN POSTGRESQL'S TLS CERTIFICATE DOES NOT VERIFY (#12856)
 *
 * With DATABASE_SSL_REJECT_UNAUTHORIZED=true (externalPostgres.ssl.verify in
 * the Helm chart), node-postgres accepts PostgreSQL's certificate only when
 * the CA in DATABASE_SSL_CA, or with none a public CA Node.js trusts, signed
 * it for the host OneUptime connects to. Node.js ends any other connection
 * with an error that names the certificate ("self-signed certificate in
 * certificate chain", "unable to verify the first certificate",
 * "Hostname/IP does not match certificate's altnames"), which says neither
 * that OneUptime's check refused it nor what to set. PostgresDatabase's
 * connect() logs the line below after it.
 *
 * The host it is checked for is the one connected to, an IP address too:
 * see withHost.
 */

// The codes Node.js gives a certificate it does not accept.
const CERTIFICATE_ERROR_CODES: ReadonlySet<string> = new Set<string>([
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "UNABLE_TO_DECRYPT_CERT_SIGNATURE",
  "UNABLE_TO_DECODE_ISSUER_PUBLIC_KEY",
  "CERT_SIGNATURE_FAILURE",
  "CERT_NOT_YET_VALID",
  "CERT_HAS_EXPIRED",
  "ERROR_IN_CERT_NOT_BEFORE_FIELD",
  "ERROR_IN_CERT_NOT_AFTER_FIELD",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "CERT_CHAIN_TOO_LONG",
  "CERT_REVOKED",
  "INVALID_CA",
  "PATH_LENGTH_EXCEEDED",
  "INVALID_PURPOSE",
  "CERT_UNTRUSTED",
  "CERT_REJECTED",
  "HOSTNAME_MISMATCH",
  "ERR_TLS_CERT_ALTNAME_INVALID",
]);

// How deep a wrapped error is searched for the certificate error it wraps.
const MAX_CAUSE_DEPTH: number = 5;

export interface CertificateError {
  code: string;
  message: string;
}

export interface PostgresTlsSettings {
  // The host OneUptime connects to, which the certificate must name.
  host: string;
  // Whether DATABASE_SSL_CA holds a CA, which then must have signed it.
  hasCa: boolean;
}

export default class PostgresTlsVerification {
  // The certificate error `error` is, or wraps (its cause), or null.
  public static findCertificateError(error: unknown): CertificateError | null {
    let current: unknown = error;

    for (let depth: number = 0; depth < MAX_CAUSE_DEPTH; depth++) {
      if (!current || typeof current !== "object") {
        return null;
      }

      const code: unknown = (current as { code?: unknown }).code;

      if (typeof code === "string" && CERTIFICATE_ERROR_CODES.has(code)) {
        const message: unknown = (current as { message?: unknown }).message;

        return {
          code: code,
          message:
            typeof message === "string" && message.trim()
              ? message.trim()
              : code,
        };
      }

      current = (current as { cause?: unknown }).cause;
    }

    return null;
  }

  /*
   * The line connect() logs when PostgreSQL's certificate did not verify,
   * or null for any other error.
   */
  public static describe(
    error: unknown,
    settings: PostgresTlsSettings = PostgresTlsVerification.getSettings(),
  ): string | null {
    const found: CertificateError | null =
      PostgresTlsVerification.findCertificateError(error);

    if (!found) {
      return null;
    }

    const signer: string = settings.hasCa
      ? "the CA in DATABASE_SSL_CA"
      : "a public CA Node.js trusts, as DATABASE_SSL_CA is empty";

    return `TLS verification of PostgreSQL's certificate failed: ${found.message} (${found.code}). OneUptime checks the certificate (DATABASE_SSL_REJECT_UNAUTHORIZED=true): ${signer} must have signed it, for ${settings.host}. Give the CA that signed it in DATABASE_SSL_CA (externalPostgres.ssl.ca, or its existingSecret, in the Helm chart), connect by a host name or address the certificate holds, or renew a certificate that expired.`;
  }

  /*
   * The TLS options of a connection to `host`, with `host` in them when it
   * is an IP address. node-postgres names the server to Node.js only by a
   * host name (SNI takes no address), and Node.js then checked a certificate
   * reached at an address against the name "localhost": one that holds the
   * address was refused, and one made for localhost taken. Given the
   * address, Node.js checks the certificate for it. TLS off (false) stays so.
   */
  public static withHost<T extends Record<string, unknown> | boolean>(
    ssl: T,
    host: string,
  ): T {
    const address: string = host.trim();

    if (typeof ssl === "boolean" || net.isIP(address) === 0) {
      return ssl;
    }

    // The same options, and the address: T with `host` set.
    return {
      ...(ssl as Record<string, unknown>),
      host: address,
    } as unknown as T;
  }

  // The app's own: DATABASE_HOST, and whether DATABASE_SSL_CA is set.
  public static getSettings(): PostgresTlsSettings {
    return {
      host: DatabaseHost.toString(),
      hasCa: Boolean(DatabaseSslCa),
    };
  }
}
