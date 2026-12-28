/*
 * WHY A CERTIFICATE ORDER FAILED (#12969).
 *
 * Every failed Let's Encrypt order is recorded with the sentence its domain's
 * Status column shows, and with one of these: what OneUptime read in Let's
 * Encrypt's answer, or in the failure that kept the order from reaching
 * Let's Encrypt. HOST's finding in OneUptime Health picks its fix by it, and
 * Network & domains counts the custom domains by it. Whose move it is, the
 * server says (rust/crates/ou-admin/src/custom_domain_renewals.rs).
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
}
