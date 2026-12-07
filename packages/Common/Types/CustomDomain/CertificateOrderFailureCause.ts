/*
 * WHY A CERTIFICATE ORDER FAILED, AND WHOSE MOVE IT IS (#12969).
 *
 * Every failed Let's Encrypt order is recorded with the sentence its domain's
 * Status column shows (CertificateOrderFailures), and with one of these: what
 * OneUptime read in Let's Encrypt's answer, or in the failure that kept the
 * order from reaching Let's Encrypt (CertificateOrderError). HOST's finding
 * in OneUptime Health picks its fix by it, and the emails to a project's
 * owners (#12983) go by it: a cause only the domain's owner can fix - its
 * DNS records, its CAA record - is not the admin's to fix, and a cause on
 * the server's side - port 80, the way out to Let's Encrypt, the
 * installation's own account - is not a project's.
 */
export enum CertificateOrderFailureCause {
  // The domain's DNS: no record for the name, or nameservers that fail.
  Dns = "dns",
  // A renewal found the domain's CNAME record no longer pointing here.
  CnameRemoved = "cname-removed",
  // A CAA record that leaves Let's Encrypt out.
  Caa = "caa",
  // A name Let's Encrypt does not issue for (not public, or forbidden).
  RejectedName = "rejected-name",
  /*
   * A limit Let's Encrypt keeps per name or registered domain: too many
   * certificates for it this week, too many failed checks this hour.
   */
  NameRateLimit = "name-rate-limit",
  /*
   * A limit of the installation's own Let's Encrypt account or address:
   * new orders, new accounts, an account paused for a name.
   */
  AccountRateLimit = "account-rate-limit",
  // Let's Encrypt could not connect to the domain on port 80, or timed out.
  Connection = "connection",
  // Port 80 of the domain answered, but not with the challenge.
  IncorrectResponse = "incorrect-response",
  /*
   * acme-client's own fetch of the challenge, from inside OneUptime's
   * network, failed: the order never asked Let's Encrypt to check.
   */
  SelfCheck = "self-check",
  // OneUptime could not reach Let's Encrypt at all.
  LetsEncryptUnreachable = "lets-encrypt-unreachable",
  Other = "other",
}

export enum CertificateOrderFailureSide {
  // The installation's admin fixes it: port 80, the way out, the account.
  Server = "server",
  // The domain's owner fixes it, or nobody needs to: it passes by itself.
  DomainOwner = "domain-owner",
}

// A domain whose last certificate order failed, for sideOf.
export interface CertificateOrderFailureFact {
  domain: string;
  cause: CertificateOrderFailureCause;
  // HOST's own certificate, which only the admin can fix.
  isPrimaryHost: boolean;
}

const DOMAIN_OWNER_CAUSES: ReadonlyArray<CertificateOrderFailureCause> = [
  CertificateOrderFailureCause.Dns,
  CertificateOrderFailureCause.CnameRemoved,
  CertificateOrderFailureCause.Caa,
  CertificateOrderFailureCause.RejectedName,
  CertificateOrderFailureCause.NameRateLimit,
];

/*
 * Port 80 that does not answer, or answers with something else, and a
 * challenge OneUptime cannot fetch from inside: one domain's own DNS (an
 * AAAA record pointing elsewhere, a CDN in front of it), or the server's
 * port 80 for every domain.
 */
const REACHABILITY_CAUSES: ReadonlyArray<CertificateOrderFailureCause> = [
  CertificateOrderFailureCause.Connection,
  CertificateOrderFailureCause.IncorrectResponse,
  CertificateOrderFailureCause.SelfCheck,
];

export default class CertificateOrderFailureCauseUtil {
  public static isCause(value: unknown): value is CertificateOrderFailureCause {
    return Object.values(CertificateOrderFailureCause).includes(
      value as CertificateOrderFailureCause,
    );
  }

  // A cause as it was stored, or null for one this version does not know.
  public static read(value: unknown): CertificateOrderFailureCause | null {
    return CertificateOrderFailureCauseUtil.isCause(value) ? value : null;
  }

  /*
   * Whose move each failing domain is, by domain. A cause of the domain's
   * own - its DNS, its CAA record, its name, a limit Let's Encrypt keeps for
   * it - is its owner's; Let's Encrypt out of reach and the installation's
   * own account are the server's. Port 80 is the server's when it fails for
   * HOST, or for two domains or more: then it is not one domain's record.
   * For one domain alone, it is that domain's. A failure OneUptime could
   * not read (Other) has no side, and is left out: whose it is, nobody
   * knows.
   */
  public static sidesOf(
    failing: Array<CertificateOrderFailureFact>,
  ): Map<string, CertificateOrderFailureSide> {
    const reachability: Array<CertificateOrderFailureFact> = failing.filter(
      (fact: CertificateOrderFailureFact): boolean => {
        return REACHABILITY_CAUSES.includes(fact.cause);
      },
    );

    const isPort80TheServers: boolean =
      reachability.length >= 2 ||
      reachability.some((fact: CertificateOrderFailureFact): boolean => {
        return fact.isPrimaryHost;
      });

    const sides: Map<string, CertificateOrderFailureSide> = new Map<
      string,
      CertificateOrderFailureSide
    >();

    for (const fact of failing) {
      if (DOMAIN_OWNER_CAUSES.includes(fact.cause)) {
        sides.set(fact.domain, CertificateOrderFailureSide.DomainOwner);
        continue;
      }

      if (REACHABILITY_CAUSES.includes(fact.cause)) {
        sides.set(
          fact.domain,
          isPort80TheServers
            ? CertificateOrderFailureSide.Server
            : CertificateOrderFailureSide.DomainOwner,
        );
        continue;
      }

      if (fact.cause !== CertificateOrderFailureCause.Other) {
        sides.set(fact.domain, CertificateOrderFailureSide.Server);
      }
    }

    return sides;
  }
}
