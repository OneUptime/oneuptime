import CertificateOrderFailureCauseUtil, {
  CertificateOrderFailureCause,
  CertificateOrderFailureSide,
} from "./CertificateOrderFailureCause";
import UploadedCertificateStageUtil, {
  UploadedCertificateStage,
} from "./UploadedCertificateStage";

/*
 * WHAT A PROJECT'S OWNERS ARE TOLD OF A CUSTOM DOMAIN'S CERTIFICATE (#12983).
 *
 * A status page's, a dashboard's or a form's custom domain belongs to its
 * project, and its certificate usually fails for a cause only the project
 * can fix: its DNS record was changed or removed, a CAA record was added,
 * the certificate it uploaded runs out. The renewal runs recorded it and
 * backed off, and the Custom Domains page's Status column said so - to
 * whoever opened it. The project's owners first heard of it from their own
 * customers, when the status page they share during an incident showed a
 * certificate error.
 *
 * Now a daily run (CustomDomainCertificateNotices) finds each domain whose
 * certificate is about to stop working for a cause of the project's own:
 *
 *   - its free certificate has failed to renew for more than
 *     CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS, with under
 *     CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT days left (RenewalFailing);
 *   - its CNAME record no longer points here, while its certificate still
 *     serves it (CnameRemoved) - failing as long, so a DNS blip during a
 *     renewal is never told of;
 *   - the certificate its owner uploaded expires within 30 days, or within
 *     7 (UploadedExpiresSoon, UploadedExpiresThisWeek; #12972).
 *
 * A cause on the server's side (CertificateOrderFailureCauseUtil.sidesOf) -
 * port 80 closed for every domain, Let's Encrypt out of reach, the
 * installation's own rate limit - is never told to a project. OneUptime
 * Health tells the server's admins only of HOST's own certificate (#13012);
 * an alert for the custom domains' is tracked in #13225.
 *
 * The domain's row keeps what was found (certificateNotice): the project's
 * Setup health says it, and its owners are emailed of it once - again only
 * when what is wrong changes, or the certificate it is about does. The
 * notice is kept while the certificate it is about is still the one served
 * and has not expired, unless the run reads a cause on the server's side:
 * a failure record lost with Redis, or one not a day old yet, does not tell
 * the owners a second time. React-free and server-safe.
 */

export enum CustomDomainCertificateNoticeState {
  // Its free certificate has failed to renew for a day, with under three weeks left.
  RenewalFailing = "renewal-failing",
  // Its CNAME record no longer points here, while its certificate still serves it.
  CnameRemoved = "cname-removed",
  // The certificate its owner uploaded expires within 30 days.
  UploadedExpiresSoon = "uploaded-expires-soon",
  // The certificate its owner uploaded expires within 7 days.
  UploadedExpiresThisWeek = "uploaded-expires-this-week",
}

/*
 * How long a free certificate's renewal must have failed, in a row, before
 * its project's owners hear of it: the renewal runs try again within hours
 * (CertificateOrderFailures' backoff), so a cause that passed by itself - a
 * DNS blip - is cleared by then.
 */
export const CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS: number = 24;

/*
 * A renewal that fails for any other cause of the project's own is told of
 * once fewer days than this are left: OneUptime renews from 25 to 40 days
 * before a certificate expires, and most failures pass in a few days.
 */
export const CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT: number = 21;

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

// What is wrong with a domain's certificate now.
export interface CustomDomainCertificateProblem {
  state: CustomDomainCertificateNoticeState;
  // Why, in English: the Status column's words of the last failed order (#12969).
  reason: string;
  // When the certificate expires, and the domain stops opening over HTTPS: an ISO date.
  stopsWorkingAt: string;
}

// What a domain's row keeps of it (certificateNotice).
export interface CustomDomainCertificateNotice
  extends CustomDomainCertificateProblem {
  // When it was first found, as an ISO date.
  foundAt: string;
  // When the project's owners were emailed of it; null while they were not.
  toldAt: string | null;
}

// A domain's last failed certificate order, as CertificateOrderFailures keeps it.
export interface CustomDomainCertificateOrderFailure {
  error: string;
  cause?: CertificateOrderFailureCause | string | null | undefined;
  failedAt: Date;
  // When the first of the failures in a row happened.
  firstFailedAt?: Date | undefined;
}

// What the daily run reads of a domain.
export interface CustomDomainCertificateFacts {
  domain: string;
  // Served with a certificate its owner uploaded.
  isCustomCertificate: boolean;
  // When that certificate expires; null when it is not known.
  uploadedCertificateExpiresAt: Date | string | null | undefined;
  // When its free certificate expires; null when it has none.
  certificateExpiresAt: Date | null | undefined;
  // Its last failed order while none since succeeded; null when none was read.
  orderFailure: CustomDomainCertificateOrderFailure | null | undefined;
  // Whose move that failure is (CertificateOrderFailureCauseUtil.sidesOf).
  orderFailureSide: CertificateOrderFailureSide | undefined;
}

// What the daily run does with a domain's notice.
export interface CustomDomainCertificateNoticeStep {
  // What the row is to keep: null for nothing.
  notice: CustomDomainCertificateNotice | null;
  // Whether its project's owners are to be emailed of it now.
  tell: boolean;
}

const UPLOADED_STATES: ReadonlyArray<CustomDomainCertificateNoticeState> = [
  CustomDomainCertificateNoticeState.UploadedExpiresSoon,
  CustomDomainCertificateNoticeState.UploadedExpiresThisWeek,
];

function toDate(value: Date | string | null | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

// "2026-12-24 10:00 UTC": the date a domain stops working, in English.
export function formatCertificateNoticeTime(value: string | Date): string {
  const date: Date | null = toDate(value);

  if (!date) {
    return String(value);
  }

  const iso: string = date.toISOString();

  return `${iso.slice(0, 10)} ${iso.slice(11, 16)} UTC`;
}

export default class CustomDomainCertificateNoticeUtil {
  public static isState(
    value: unknown,
  ): value is CustomDomainCertificateNoticeState {
    return Object.values(CustomDomainCertificateNoticeState).includes(
      value as CustomDomainCertificateNoticeState,
    );
  }

  // About a certificate its owner uploaded, rather than a free one.
  public static isUploadedState(
    state: CustomDomainCertificateNoticeState,
  ): boolean {
    return UPLOADED_STATES.includes(state);
  }

  /*
   * What the project's owners are to hear of a domain's certificate now, or
   * null: nothing wrong, nothing of theirs, or not for long enough yet.
   */
  public static findProblem(
    facts: CustomDomainCertificateFacts,
    now: Date,
  ): CustomDomainCertificateProblem | null {
    if (facts.isCustomCertificate) {
      return CustomDomainCertificateNoticeUtil.findUploadedProblem(facts, now);
    }

    const expiresAt: Date | null = toDate(facts.certificateExpiresAt);
    const failure: CustomDomainCertificateOrderFailure | null | undefined =
      facts.orderFailure;

    // No certificate serves it, or the one it had has expired: not "still served".
    if (!expiresAt || expiresAt.getTime() <= now.getTime() || !failure) {
      return null;
    }

    if (facts.orderFailureSide !== CertificateOrderFailureSide.DomainOwner) {
      return null;
    }

    const failingSince: Date | null = toDate(
      failure.firstFailedAt || failure.failedAt,
    );

    if (
      !failingSince ||
      now.getTime() - failingSince.getTime() <
        CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS * HOUR_IN_MS
    ) {
      return null;
    }

    if (
      CertificateOrderFailureCauseUtil.read(failure.cause) ===
      CertificateOrderFailureCause.CnameRemoved
    ) {
      return {
        state: CustomDomainCertificateNoticeState.CnameRemoved,
        reason: failure.error,
        stopsWorkingAt: expiresAt.toISOString(),
      };
    }

    if (
      expiresAt.getTime() - now.getTime() >=
      CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT * DAY_IN_MS
    ) {
      return null;
    }

    return {
      state: CustomDomainCertificateNoticeState.RenewalFailing,
      reason: failure.error,
      stopsWorkingAt: expiresAt.toISOString(),
    };
  }

  /*
   * What the row is to keep, given the notice it keeps and what is found
   * now, and whether the owners are to be told: once for each state of
   * each certificate, and only while `mayTell` (the emails are on). A
   * notice found again keeps when it was told; one not found again is kept
   * while it may still hold (isStillCurrent).
   */
  public static next(data: {
    kept: CustomDomainCertificateNotice | null;
    found: CustomDomainCertificateProblem | null;
    facts: CustomDomainCertificateFacts;
    now: Date;
    mayTell: boolean;
  }): CustomDomainCertificateNoticeStep {
    const { kept, found } = data;

    if (found) {
      const notice: CustomDomainCertificateNotice =
        kept &&
        kept.state === found.state &&
        kept.stopsWorkingAt === found.stopsWorkingAt
          ? { ...kept, reason: found.reason }
          : {
              ...found,
              foundAt: data.now.toISOString(),
              toldAt: null,
            };

      return {
        notice: notice,
        tell: data.mayTell && !notice.toldAt,
      };
    }

    if (
      kept &&
      CustomDomainCertificateNoticeUtil.isStillCurrent(
        kept,
        data.facts,
        data.now,
      )
    ) {
      return { notice: kept, tell: false };
    }

    return { notice: null, tell: false };
  }

  /*
   * Whether a notice the run did not find again still holds: a free
   * certificate's, while that certificate is still the one the domain has
   * and has not expired, unless the run read a cause on the server's side
   * now. Its failure record can be gone - Redis restarted - or not a day
   * old yet; the certificate is not renewed all the same. An uploaded
   * certificate's is read from the row each time: not found, it does not.
   */
  public static isStillCurrent(
    notice: CustomDomainCertificateNotice,
    facts: CustomDomainCertificateFacts,
    now: Date,
  ): boolean {
    const stopsWorkingAt: Date | null = toDate(notice.stopsWorkingAt);

    if (
      !stopsWorkingAt ||
      stopsWorkingAt.getTime() <= now.getTime() ||
      CustomDomainCertificateNoticeUtil.isUploadedState(notice.state) ||
      facts.isCustomCertificate
    ) {
      return false;
    }

    const expiresAt: Date | null = toDate(facts.certificateExpiresAt);

    if (!expiresAt || expiresAt.getTime() !== stopsWorkingAt.getTime()) {
      return false;
    }

    return !(
      facts.orderFailure &&
      facts.orderFailureSide === CertificateOrderFailureSide.Server
    );
  }

  // A notice as a row keeps it, or null for anything else.
  public static parse(value: unknown): CustomDomainCertificateNotice | null {
    if (!value || typeof value !== "object") {
      return null;
    }

    const json: Record<string, unknown> = value as Record<string, unknown>;

    if (
      !CustomDomainCertificateNoticeUtil.isState(json["state"]) ||
      typeof json["reason"] !== "string" ||
      !toDate(json["stopsWorkingAt"] as string) ||
      !toDate(json["foundAt"] as string)
    ) {
      return null;
    }

    return {
      state: json["state"],
      reason: json["reason"],
      stopsWorkingAt: toDate(json["stopsWorkingAt"] as string)!.toISOString(),
      foundAt: toDate(json["foundAt"] as string)!.toISOString(),
      toldAt: toDate(json["toldAt"] as string)?.toISOString() || null,
    };
  }

  // Whether two notices say the same, told alike: the row is written only on a change.
  public static isSame(
    a: CustomDomainCertificateNotice | null,
    b: CustomDomainCertificateNotice | null,
  ): boolean {
    if (!a || !b) {
      return a === b;
    }

    return (
      a.state === b.state &&
      a.reason === b.reason &&
      a.stopsWorkingAt === b.stopsWorkingAt &&
      a.foundAt === b.foundAt &&
      a.toldAt === b.toldAt
    );
  }

  private static findUploadedProblem(
    facts: CustomDomainCertificateFacts,
    now: Date,
  ): CustomDomainCertificateProblem | null {
    const expiresAt: Date | null = toDate(facts.uploadedCertificateExpiresAt);
    const stage: UploadedCertificateStage | null =
      UploadedCertificateStageUtil.stageOf(expiresAt, now);

    if (
      !expiresAt ||
      (stage !== UploadedCertificateStage.ExpiresSoon &&
        stage !== UploadedCertificateStage.ExpiresThisWeek)
    ) {
      return null;
    }

    return {
      state:
        stage === UploadedCertificateStage.ExpiresThisWeek
          ? CustomDomainCertificateNoticeState.UploadedExpiresThisWeek
          : CustomDomainCertificateNoticeState.UploadedExpiresSoon,
      reason: `The certificate uploaded for ${facts.domain} expires on ${formatCertificateNoticeTime(expiresAt)}. Upload a renewed certificate on its Custom Domains page before then.`,
      stopsWorkingAt: expiresAt.toISOString(),
    };
  }
}
