import {
  UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
  UPLOADED_CERTIFICATE_MISSING_MESSAGE,
  UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
  UPLOADED_CERTIFICATE_REFUSALS,
  UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
  UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
  UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
  UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
  UPLOADED_KEY_UNREADABLE_MESSAGE,
} from "../../../Types/CustomDomain/UploadedCertificateRefusals";
import BadDataException from "../../../Types/Exception/BadDataException";
import ServerSetColumns from "../Database/ServerSetColumns";
import crypto from "crypto";

/*
 * A CERTIFICATE A CUSTOMER UPLOADS FOR THEIR OWN DOMAIN, AND ITS PRIVATE KEY.
 *
 * A status page's, a dashboard's or a form's custom domain can be served
 * with a certificate its owner uploads instead of the free one OneUptime
 * orders (isCustomCertificate, customCertificate, customCertificateKey on
 * StatusPageDomain, DashboardDomain and FormDomain). nginx serves the pair
 * as it is (rust/crates/ou-ingress writes it to disk), so a pair it cannot
 * use leaves the domain without a working certificate - and since the key is
 * never shown again once it is saved (it is write-only, and encrypted at
 * rest), whoever uploaded it could not tell what went wrong.
 *
 * So the pair is checked whenever a write makes the domain serve one: on a
 * create with the switch on, and on an update that turns the switch on or
 * writes either half while it is on - the half the update does not write
 * read from the row. The pair must be:
 *
 *   - both there;
 *   - a certificate in PEM (the first one of a chain is the domain's own);
 *   - a private key in PEM, without a passphrase - nginx cannot type one;
 *   - the key the certificate was issued for;
 *   - valid now - not expired, not before its validity starts - and for
 *     the domain: one of its names, or a wildcard, covers it (#12972).
 *     Browsers refuse it otherwise, the day the domain goes live.
 *
 * And the write keeps when the certificate expires with it
 * (customCertificateExpiresAt), so Setup health, the Custom Domains page
 * and the emails to the project's owners (#12983) can say so before it
 * does; Admin Health's Network & domains only counts it (#13012). A row
 * saved before that was kept is read by a data migration
 * (AddCustomCertificateExpiresAt); one whose certificate cannot be read
 * keeps none, and keeps serving as before.
 *
 * Each refusal says which half is wrong and how to fix it, in words that
 * never quote what was pasted. Nothing here logs either half. The words are
 * Types/CustomDomain/UploadedCertificateRefusals', shared with the Edit
 * dialog, which says each under the half it is about, in the reader's
 * language; they are re-exported here for the server's own callers.
 */

export {
  UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
  UPLOADED_CERTIFICATE_MISSING_MESSAGE,
  UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
  UPLOADED_CERTIFICATE_REFUSALS,
  UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
  UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
  UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
  UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
  UPLOADED_KEY_UNREADABLE_MESSAGE,
};

// What a domain's write and row hold of an uploaded certificate.
export interface UploadedCertificateColumns {
  isCustomCertificate?: boolean | null | undefined;
  customCertificate?: string | null | undefined;
  customCertificateKey?: string | null | undefined;
  // The name the certificate must cover; a create has it once it is built.
  fullDomain?: string | null | undefined;
  // When the certificate expires: OneUptime's, from the certificate.
  customCertificateExpiresAt?: Date | null | undefined;
}

// The select that reads them, for a hook that reads the rows an update writes.
export const UPLOADED_CERTIFICATE_SELECT: {
  isCustomCertificate: true;
  customCertificate: true;
  customCertificateKey: true;
  fullDomain: true;
} = {
  isCustomCertificate: true,
  customCertificate: true,
  customCertificateKey: true,
  fullDomain: true,
};

/*
 * A key in PEM that only a passphrase opens: PKCS #8's encrypted form, or
 * the traditional one's "Proc-Type: 4,ENCRYPTED" header.
 */
const ENCRYPTED_KEY_MARKERS: ReadonlyArray<string> = [
  "-----BEGIN ENCRYPTED PRIVATE KEY-----",
  "Proc-Type: 4,ENCRYPTED",
];

// What OpenSSL answers when a key it was handed needs a passphrase.
const PASSPHRASE_ERROR_CODES: ReadonlyArray<string> = [
  "ERR_MISSING_PASSPHRASE",
  "ERR_OSSL_CRYPTO_INTERRUPTED_OR_CANCELLED",
  "ERR_OSSL_BAD_DECRYPT",
];

const readText: (value: unknown) => string = (value: unknown): string => {
  return typeof value === "string" ? value.trim() : "";
};

export default class UploadedCertificate {
  /*
   * Throws, with what to do, unless the certificate and key make a pair
   * nginx can serve (see above). Both are read as they will be stored:
   * trimmed (normalize).
   */
  public static assertServable(data: {
    certificate: unknown;
    privateKey: unknown;
    // The domain it is to serve; its names are not asked about without one.
    domain?: string | null | undefined;
    now?: Date | undefined;
  }): void {
    const certificateText: string = readText(data.certificate);
    const privateKeyText: string = readText(data.privateKey);

    if (!certificateText || !privateKeyText) {
      throw new BadDataException(UPLOADED_CERTIFICATE_MISSING_MESSAGE);
    }

    let certificate: crypto.X509Certificate;

    try {
      // A chain's first certificate is the domain's own.
      certificate = new crypto.X509Certificate(certificateText);
    } catch {
      throw new BadDataException(UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE);
    }

    UploadedCertificate.assertValidFor({
      certificate: certificate,
      domain: readText(data.domain),
      now: data.now || new Date(),
    });

    if (
      ENCRYPTED_KEY_MARKERS.some((marker: string): boolean => {
        return privateKeyText.includes(marker);
      })
    ) {
      throw new BadDataException(UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE);
    }

    let privateKey: crypto.KeyObject;

    try {
      privateKey = crypto.createPrivateKey({
        key: privateKeyText,
        format: "pem",
      });
    } catch (err) {
      const code: unknown = (err as { code?: unknown } | null)?.code;

      if (typeof code === "string" && PASSPHRASE_ERROR_CODES.includes(code)) {
        throw new BadDataException(UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE);
      }

      throw new BadDataException(UPLOADED_KEY_UNREADABLE_MESSAGE);
    }

    let isPair: boolean = false;

    try {
      isPair = certificate.checkPrivateKey(privateKey);
    } catch {
      isPair = false;
    }

    if (!isPair) {
      throw new BadDataException(UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE);
    }
  }

  /*
   * A certificate browsers take today for `domain`: its validity has
   * started and not ended, and one of its names covers the domain -
   * X509Certificate.checkHost, which reads the subject alternative names
   * (the common name only without any), wildcards included as browsers
   * read them: *.acme.com covers status.acme.com, not acme.com or
   * a.status.acme.com.
   */
  private static assertValidFor(data: {
    certificate: crypto.X509Certificate;
    domain: string;
    now: Date;
  }): void {
    const validFrom: number = new Date(data.certificate.validFrom).getTime();
    const validTo: number = new Date(data.certificate.validTo).getTime();
    const now: number = data.now.getTime();

    if (!Number.isNaN(validTo) && validTo <= now) {
      throw new BadDataException(UPLOADED_CERTIFICATE_EXPIRED_MESSAGE);
    }

    if (!Number.isNaN(validFrom) && validFrom > now) {
      throw new BadDataException(UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE);
    }

    const domain: string = data.domain.toLowerCase().replace(/\.$/, "");

    if (domain && !data.certificate.checkHost(domain)) {
      throw new BadDataException(UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE);
    }
  }

  /*
   * When a certificate in PEM expires - the first of a chain, the domain's
   * own - or null when there is none, or it cannot be read.
   */
  public static expiryOf(certificate: unknown): Date | null {
    const text: string = readText(certificate);

    if (!text) {
      return null;
    }

    try {
      const expiresAt: Date = new Date(
        new crypto.X509Certificate(text).validTo,
      );

      return Number.isNaN(expiresAt.getTime()) ? null : expiresAt;
    } catch {
      return null;
    }
  }

  /*
   * A write's certificate and key as they are stored: without the blank
   * lines and spaces a paste picks up around them, which nginx would trip
   * over at the start of the file. A value a write does not set is left
   * alone. A write of the certificate keeps when it expires with it
   * (customCertificateExpiresAt): OneUptime's value, marked as such, as
   * nobody else writes that column (ServerSetColumns).
   */
  public static normalize(data: UploadedCertificateColumns): void {
    if (typeof data.customCertificate === "string") {
      data.customCertificate = data.customCertificate.trim();
    }

    if (typeof data.customCertificateKey === "string") {
      data.customCertificateKey = data.customCertificateKey.trim();
    }

    if (data.customCertificate !== undefined) {
      ServerSetColumns.set(data as Record<string, unknown>, {
        customCertificateExpiresAt: UploadedCertificate.expiryOf(
          data.customCertificate,
        ),
      });
    }
  }

  /*
   * A new domain that serves its own certificate brings a pair that works.
   * One on the free certificate is not asked about whatever else it sends.
   */
  public static assertCreateIsServable(data: UploadedCertificateColumns): void {
    UploadedCertificate.normalize(data);

    if (!data.isCustomCertificate) {
      return;
    }

    UploadedCertificate.assertServable({
      certificate: data.customCertificate,
      privateKey: data.customCertificateKey,
      domain: data.fullDomain,
    });
  }

  /*
   * Whether an update writes anything that decides the certificate a
   * domain serves: the switch, the certificate or its key.
   */
  public static isWrittenBy(data: UploadedCertificateColumns): boolean {
    return (
      data.isCustomCertificate !== undefined ||
      data.customCertificate !== undefined ||
      data.customCertificateKey !== undefined
    );
  }

  /*
   * An update leaves every domain it writes with a pair that works, when it
   * serves its own certificate after the update: the switch as the update
   * sets it, else as the row has it, and each half as the update writes it,
   * else as the row keeps it - a renewed certificate with the key already
   * saved, say, which the edit form leaves blank as it never shows the key.
   * The rows are read (readRows: the service's findRowsAndHoldUpdateToThem)
   * only when the update writes one of the three and does not turn the
   * switch off.
   */
  public static async assertUpdateIsServable(data: {
    data: UploadedCertificateColumns;
    readRows: () => Promise<Array<UploadedCertificateColumns>>;
  }): Promise<void> {
    UploadedCertificate.normalize(data.data);

    if (
      !UploadedCertificate.isWrittenBy(data.data) ||
      data.data.isCustomCertificate === false ||
      data.data.isCustomCertificate === null
    ) {
      return;
    }

    for (const row of await data.readRows()) {
      const isCustomCertificate: boolean = Boolean(
        data.data.isCustomCertificate !== undefined
          ? data.data.isCustomCertificate
          : row.isCustomCertificate,
      );

      if (!isCustomCertificate) {
        continue;
      }

      UploadedCertificate.assertServable({
        certificate:
          data.data.customCertificate !== undefined
            ? data.data.customCertificate
            : row.customCertificate,
        privateKey:
          data.data.customCertificateKey !== undefined
            ? data.data.customCertificateKey
            : row.customCertificateKey,
        domain:
          data.data.fullDomain !== undefined
            ? data.data.fullDomain
            : row.fullDomain,
      });
    }
  }
}
