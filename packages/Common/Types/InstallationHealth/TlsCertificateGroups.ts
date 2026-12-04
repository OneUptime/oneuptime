import CertificateOrderFailureCauseUtil, {
  CertificateOrderFailureCause,
  CertificateOrderFailureFact,
  CertificateOrderFailureSide,
} from "../CustomDomain/CertificateOrderFailureCause";

// What Admin Health's TLS finding needs of a certificate to group it.
export interface TlsCertificateGroupItem {
  domain: string;
  // Left out by a reader from before #12969.
  isPrimaryHost?: boolean | undefined;
  lastOrderCause?: string | null | undefined;
}

export interface TlsCertificateGroups<T extends TlsCertificateGroupItem> {
  /*
   * A finding each: HOST's certificate, a custom domain whose order failed
   * for a cause OneUptime did not record or could not read, and every
   * certificate a reader from before #12969 sent, which does not say whose
   * it is.
   */
  perDomain: Array<T>;
  // Custom domains failing for a cause only their projects can fix.
  domainOwners: Array<T>;
  // Custom domains failing for a cause on this server's side.
  server: Array<T>;
}

/*
 * WHOSE MOVE EACH FAILING CERTIFICATE IS, FOR ADMIN HEALTH (#12969).
 *
 * Admin Health listed every custom domain whose certificate failed to renew
 * as a finding of its own, to fix, linked to the host settings - a project
 * whose CNAME record was removed included, which the admin cannot fix. Ten
 * of them were ten findings to fix, and admins learned to look past the
 * TLS card, HOST's own certificate included. So a custom domain whose last
 * order failed for a cause only its project can fix goes into one finding
 * for all of them, worth a look; one that failed for a cause on the
 * server's side (CertificateOrderFailureCauseUtil.sidesOf) into one to fix.
 */
export default class TlsCertificateGroupsUtil {
  public static split<T extends TlsCertificateGroupItem>(
    items: Array<T>,
  ): TlsCertificateGroups<T> {
    const failing: Array<CertificateOrderFailureFact> = [];

    for (const item of items) {
      const cause: CertificateOrderFailureCause | null =
        CertificateOrderFailureCauseUtil.read(item.lastOrderCause);

      if (cause) {
        failing.push({
          domain: item.domain,
          cause: cause,
          isPrimaryHost: item.isPrimaryHost === true,
        });
      }
    }

    const sides: Map<string, CertificateOrderFailureSide> =
      CertificateOrderFailureCauseUtil.sidesOf(failing);

    const groups: TlsCertificateGroups<T> = {
      perDomain: [],
      domainOwners: [],
      server: [],
    };

    for (const item of items) {
      const side: CertificateOrderFailureSide | undefined = sides.get(
        item.domain,
      );

      if (item.isPrimaryHost !== false || !side) {
        groups.perDomain.push(item);
      } else if (side === CertificateOrderFailureSide.DomainOwner) {
        groups.domainOwners.push(item);
      } else {
        groups.server.push(item);
      }
    }

    return groups;
  }
}
