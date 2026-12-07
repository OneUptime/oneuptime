/*
 * LEAD TIMES FOR A CERTIFICATE THAT LIVES LESS THAN 90 DAYS (#12984).
 *
 * When a certificate is renewed, and when Admin Health says it expires soon,
 * are lead times made for Let's Encrypt's 90-day certificates: 30 days for
 * HOST's, 25 to 40 for a custom domain's, 14 for the warning. An ACME server
 * of your own (ACME_DIRECTORY_URL) may issue for a month (HashiCorp Vault's
 * default) or a day (step-ca's). With those lead times, such a certificate
 * would be ordered again on every run and said to expire soon all its life,
 * so it gets the same share of its life instead: 30 days of a 90-day
 * certificate are 8 hours of a 24-hour one.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// The lifetime the lead times are made for: Let's Encrypt's.
export const LEAD_TIME_LIFETIME_IN_DAYS: number = 90;

export default class CertificateLifetime {
  /*
   * The lead time for this certificate. As it is when the certificate lives
   * about 90 days or more - Let's Encrypt's start an hour before they are
   * issued - or its issue date is not known; the same share of its life when
   * it lives less.
   */
  public static leadTimeInMs(data: {
    // The lead time of a 90-day certificate.
    leadTimeInMs: number;
    issuedAt?: Date | string | null | undefined;
    expiresAt: Date | string;
  }): number {
    const issuedAtInMs: number = data.issuedAt
      ? new Date(data.issuedAt).getTime()
      : Number.NaN;
    const lifetimeInMs: number =
      new Date(data.expiresAt).getTime() - issuedAtInMs;
    const fullLifetimeInMs: number = LEAD_TIME_LIFETIME_IN_DAYS * DAY_IN_MS;

    if (
      !Number.isFinite(lifetimeInMs) ||
      lifetimeInMs <= 0 ||
      lifetimeInMs >= fullLifetimeInMs - DAY_IN_MS
    ) {
      return data.leadTimeInMs;
    }

    return data.leadTimeInMs * (lifetimeInMs / fullLifetimeInMs);
  }
}
