/*
 * HOW CLOSE AN UPLOADED CERTIFICATE IS TO EXPIRING (#12972).
 *
 * A custom domain served with a certificate its owner uploaded keeps when
 * that certificate expires (customCertificateExpiresAt). Nobody but its
 * owner can renew it, so the Custom Domains page's Status column and the
 * project's Setup health say so from UPLOADED_CERTIFICATE_WARNING_DAYS
 * before it expires, and the project's owners are emailed then and again
 * UPLOADED_CERTIFICATE_LAST_WARNING_DAYS before (#12983). React-free and
 * server-safe: the server and the Dashboard read it alike.
 */

export const UPLOADED_CERTIFICATE_WARNING_DAYS: number = 30;
export const UPLOADED_CERTIFICATE_LAST_WARNING_DAYS: number = 7;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

export enum UploadedCertificateStage {
  // More than UPLOADED_CERTIFICATE_WARNING_DAYS to go.
  Valid = "valid",
  // UPLOADED_CERTIFICATE_WARNING_DAYS or less to go.
  ExpiresSoon = "expires-soon",
  // UPLOADED_CERTIFICATE_LAST_WARNING_DAYS or less to go.
  ExpiresThisWeek = "expires-this-week",
  Expired = "expired",
}

export default class UploadedCertificateStageUtil {
  /*
   * Where a certificate that expires at `expiresAt` stands at `now`, or
   * null when its expiry is not known: none was kept, or it could not be
   * read - a certificate OneUptime cannot read keeps serving as it did.
   */
  public static stageOf(
    expiresAt: Date | string | null | undefined,
    now: Date,
  ): UploadedCertificateStage | null {
    const expiresAtInMs: number = expiresAt
      ? new Date(expiresAt).getTime()
      : Number.NaN;

    if (Number.isNaN(expiresAtInMs)) {
      return null;
    }

    const leftInMs: number = expiresAtInMs - now.getTime();

    if (leftInMs <= 0) {
      return UploadedCertificateStage.Expired;
    }

    if (leftInMs <= UPLOADED_CERTIFICATE_LAST_WARNING_DAYS * DAY_IN_MS) {
      return UploadedCertificateStage.ExpiresThisWeek;
    }

    if (leftInMs <= UPLOADED_CERTIFICATE_WARNING_DAYS * DAY_IN_MS) {
      return UploadedCertificateStage.ExpiresSoon;
    }

    return UploadedCertificateStage.Valid;
  }
}
