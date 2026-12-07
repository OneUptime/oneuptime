import { translationKey } from "../Translator";

/*
 * THE CERTIFICATE AUTHORITIES OF YOUR OWN THAT ONEUPTIME TRUSTS, AS
 * ONEUPTIME HEALTH SAYS THEM (#12974).
 *
 * An SMTP relay, an SSO provider, a webhook or a TLS-inspecting proxy whose
 * certificate an authority of your own signed: OneUptime trusts it when that
 * authority's certificate is in the PEM file NODE_EXTRA_CA_CERTS names.
 * Docker Compose points it at the file TRUSTED_CA_CERTIFICATES_FILE names in
 * config.env, the Helm chart at ssl.trustedCaBundle. The server reads the
 * file as Node.js does (Server/Utils/TrustedCaCertificates), and this says:
 *
 *   - a finding to fix when the file cannot be read or holds no
 *     certificate: Node.js then trusts none of it, and says so only once,
 *     in the log, when it starts;
 *   - a finding for each certificate that expires within
 *     TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS (worth a look) or has
 *     expired (to fix): the servers it signed are then refused.
 *
 * Each certificate is named by its subject and expiry alone, never its
 * contents. Pure, with no Node or browser APIs.
 */

// How long before one of them expires Admin Health says so.
export const TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS: number = 30;

// One certificate of the file, as the server read it.
export interface InstallationHealthTrustedCaCertificate {
  // "CN=Example Root CA, O=Example".
  subject: string;
  // ISO 8601.
  expiresAt: string;
  // Whole days left; below 0 once it has expired.
  daysUntilExpiry: number;
  // SHA-256, as OpenSSL shows it (AB:CD:...): a finding's id carries it.
  fingerprint: string;
}

// The file NODE_EXTRA_CA_CERTS names, on a server that names one.
export interface InstallationHealthTrustedCaCertificates {
  certificates: Array<InstallationHealthTrustedCaCertificate>;
  // "unreadable" or "no-certificates" (TrustedCaCertificatesProblem), else null.
  problem?: string | null | undefined;
  // Why it could not be read: the error's code, such as ENOENT.
  reason?: string | null | undefined;
}

export enum TrustedCaCertificateNoticeKind {
  Unreadable = "unreadable",
  NoCertificates = "no-certificates",
  Expired = "expired",
  Expiring = "expiring",
}

export interface TrustedCaCertificateNotice {
  kind: TrustedCaCertificateNoticeKind;
  // The certificate it is about; null for the file.
  certificate: InstallationHealthTrustedCaCertificate | null;
}

// The words of a file that holds no certificate; the catalogue has the others.
export const INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS: string =
  translationKey(
    "The file of certificate authorities OneUptime was given to trust holds no certificate, so OneUptime refuses the servers your own certificate authority signed.",
  );

// The words of a certificate that has not expired yet.
export const INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS: string =
  translationKey(
    "{{subject}}, a certificate authority OneUptime trusts as your own, expires in {{expiresIn}}, on {{expiresAt}}. From then on OneUptime refuses the servers it signed.",
  );

export default class TrustedCaCertificatesHealthUtil {
  /**
   * What OneUptime Health says of the file: nothing for a server that
   * names none, or whose certificates are all fine for longer than
   * TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS. Certificates soonest to
   * expire first.
   */
  public static getNotices(
    facts: InstallationHealthTrustedCaCertificates | null | undefined,
  ): Array<TrustedCaCertificateNotice> {
    if (!facts) {
      return [];
    }

    if (facts.problem === TrustedCaCertificateNoticeKind.Unreadable) {
      return [
        { kind: TrustedCaCertificateNoticeKind.Unreadable, certificate: null },
      ];
    }

    if (
      facts.problem === TrustedCaCertificateNoticeKind.NoCertificates ||
      !Array.isArray(facts.certificates) ||
      facts.certificates.length === 0
    ) {
      return [
        {
          kind: TrustedCaCertificateNoticeKind.NoCertificates,
          certificate: null,
        },
      ];
    }

    return facts.certificates
      .filter((certificate: InstallationHealthTrustedCaCertificate) => {
        return (
          typeof certificate.daysUntilExpiry === "number" &&
          certificate.daysUntilExpiry <= TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS
        );
      })
      .sort(
        (
          a: InstallationHealthTrustedCaCertificate,
          b: InstallationHealthTrustedCaCertificate,
        ) => {
          return a.daysUntilExpiry - b.daysUntilExpiry;
        },
      )
      .map(
        (
          certificate: InstallationHealthTrustedCaCertificate,
        ): TrustedCaCertificateNotice => {
          return {
            kind:
              certificate.daysUntilExpiry < 0
                ? TrustedCaCertificateNoticeKind.Expired
                : TrustedCaCertificateNoticeKind.Expiring,
            certificate: certificate,
          };
        },
      );
  }

  /*
   * What a certificate's finding id carries: its fingerprint, without the
   * colons, so the same certificate keeps the same id.
   */
  public static getIdSuffix(
    certificate: InstallationHealthTrustedCaCertificate,
  ): string {
    return String(certificate.fingerprint || "")
      .replace(/[^0-9A-Fa-f]/g, "")
      .toLowerCase()
      .slice(0, 16);
  }
}
