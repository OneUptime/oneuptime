import UploadedCertificate, {
  UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
  UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
  UPLOADED_CERTIFICATE_REFUSALS,
  UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
  UploadedCertificateColumns,
} from "../../../../Server/Utils/CustomDomain/UploadedCertificate";
import ServerSetColumns from "../../../../Server/Utils/Database/ServerSetColumns";
import SelfSignedCertificate, {
  SelfSignedKeyPair,
} from "../../../../Server/Utils/SelfSignedCertificate";
import { isUploadedCertificateRefusal } from "../../../../Types/CustomDomain/UploadedCertificateRefusals";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { beforeAll, describe, expect, test } from "@jest/globals";
import crypto from "crypto";

/*
 * An uploaded certificate browsers would refuse the day the domain goes
 * live is refused when it is saved (#12972): one that has expired, one
 * whose validity has not started, and one whose names do not cover the
 * domain - a wildcard that does is taken. And the write keeps when it
 * expires, for Setup health, the Status column and Admin Health.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const NOW: Date = new Date();

const daysFromNow: (days: number) => Date = (days: number): Date => {
  return new Date(NOW.getTime() + days * DAY_IN_MS);
};

let expired: SelfSignedKeyPair;
let notYetValid: SelfSignedKeyPair;
let valid: SelfSignedKeyPair;
let wildcard: SelfSignedKeyPair;

beforeAll(async () => {
  [expired, notYetValid, valid, wildcard] = await Promise.all([
    SelfSignedCertificate.create({
      commonName: "status.acme.com",
      notBefore: daysFromNow(-400),
      validForDays: 365,
    }),
    SelfSignedCertificate.create({
      commonName: "status.acme.com",
      notBefore: daysFromNow(2),
      validForDays: 90,
    }),
    SelfSignedCertificate.create({
      commonName: "status.acme.com",
      notBefore: daysFromNow(-1),
      validForDays: 90,
    }),
    SelfSignedCertificate.create({
      commonName: "*.acme.com",
      notBefore: daysFromNow(-1),
      validForDays: 20,
    }),
  ]);
}, 120_000);

function refusalOf(run: () => void): string | null {
  try {
    run();
  } catch (err) {
    expect(err).toBeInstanceOf(BadDataException);
    return (err as Error).message;
  }

  return null;
}

function servable(pair: SelfSignedKeyPair, domain: string): () => void {
  return (): void => {
    UploadedCertificate.assertServable({
      certificate: pair.certificate,
      privateKey: pair.privateKey,
      domain: domain,
    });
  };
}

describe("a certificate browsers would refuse is not saved", () => {
  test("an expired one", () => {
    expect(refusalOf(servable(expired, "status.acme.com"))).toBe(
      UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
    );
  });

  test("one whose validity has not started", () => {
    expect(refusalOf(servable(notYetValid, "status.acme.com"))).toBe(
      UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
    );
  });

  test("one issued for another name", () => {
    expect(refusalOf(servable(valid, "other.acme.com"))).toBe(
      UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
    );
  });

  test("a wildcard that covers the domain is taken; one that does not is refused", () => {
    expect(refusalOf(servable(wildcard, "status.acme.com"))).toBeNull();
    expect(refusalOf(servable(wildcard, "acme.com"))).toBe(
      UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
    );
    expect(refusalOf(servable(wildcard, "a.status.acme.com"))).toBe(
      UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
    );
  });

  test("the domain is read as a name: its case and a trailing dot do not matter", () => {
    expect(refusalOf(servable(valid, "Status.Acme.com."))).toBeNull();
  });

  test("a valid certificate for the domain is taken", () => {
    expect(refusalOf(servable(valid, "status.acme.com"))).toBeNull();
  });

  test("a create is checked against the domain it adds", () => {
    const data: UploadedCertificateColumns = {
      isCustomCertificate: true,
      customCertificate: valid.certificate,
      customCertificateKey: valid.privateKey,
      fullDomain: "other.acme.com",
    };

    expect(
      refusalOf(() => {
        UploadedCertificate.assertCreateIsServable(data);
      }),
    ).toBe(UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE);
  });

  test("an update that pastes only the key is checked with the certificate and the domain the row keeps", async () => {
    await expect(
      UploadedCertificate.assertUpdateIsServable({
        data: { customCertificateKey: expired.privateKey },
        readRows: async (): Promise<Array<UploadedCertificateColumns>> => {
          return [
            {
              isCustomCertificate: true,
              customCertificate: expired.certificate,
              customCertificateKey: expired.privateKey,
              fullDomain: "status.acme.com",
            },
          ];
        },
      }),
    ).rejects.toThrow(UPLOADED_CERTIFICATE_EXPIRED_MESSAGE);
  });

  test("the Edit dialog says each under the certificate, the half it is about", () => {
    for (const refusal of [
      UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
      UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE,
      UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
    ]) {
      expect(UPLOADED_CERTIFICATE_REFUSALS).toContain(refusal);
      expect(isUploadedCertificateRefusal(refusal)).toBe(true);
    }
  });
});

describe("a write keeps when its certificate expires", () => {
  test("read from the certificate; nothing for one that cannot be read", () => {
    expect(UploadedCertificate.expiryOf(valid.certificate)).toEqual(
      new Date(new crypto.X509Certificate(valid.certificate).validTo),
    );
    expect(UploadedCertificate.expiryOf("not a certificate")).toBeNull();
    expect(UploadedCertificate.expiryOf("")).toBeNull();
    expect(UploadedCertificate.expiryOf(null)).toBeNull();
  });

  test("a write of the certificate stores its expiry, as OneUptime's", () => {
    const data: UploadedCertificateColumns = {
      customCertificate: `\n  ${wildcard.certificate}\n`,
    };

    UploadedCertificate.normalize(data);

    expect(data.customCertificate).toBe(wildcard.certificate.trim());
    expect(data.customCertificateExpiresAt).toEqual(
      new Date(new crypto.X509Certificate(wildcard.certificate).validTo),
    );
    expect(ServerSetColumns.isMarked(data, "customCertificateExpiresAt")).toBe(
      true,
    );
  });

  test("a write that clears the certificate clears its expiry; one that leaves it alone leaves it", () => {
    const cleared: UploadedCertificateColumns = { customCertificate: null };
    UploadedCertificate.normalize(cleared);
    expect(cleared.customCertificateExpiresAt).toBeNull();

    const keyOnly: UploadedCertificateColumns = {
      customCertificateKey: valid.privateKey,
    };
    UploadedCertificate.normalize(keyOnly);
    expect("customCertificateExpiresAt" in keyOnly).toBe(false);
  });
});
