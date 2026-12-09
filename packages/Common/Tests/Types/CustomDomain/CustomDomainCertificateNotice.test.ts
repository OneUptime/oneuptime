import CustomDomainCertificateNoticeUtil, {
  CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT,
  CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS,
  CustomDomainCertificateFacts,
  CustomDomainCertificateNotice,
  CustomDomainCertificateNoticeState,
  CustomDomainCertificateNoticeStep,
  CustomDomainCertificateProblem,
  formatCertificateNoticeTime,
} from "../../../Types/CustomDomain/CustomDomainCertificateNotice";
import {
  CertificateOrderFailureCause,
  CertificateOrderFailureSide,
} from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import { describe, expect, test } from "@jest/globals";

/*
 * What a project's owners are told of a custom domain's certificate
 * (#12983): a free certificate whose renewal fails for a cause of the
 * project's own, a CNAME record removed while the certificate still
 * serves, an uploaded certificate 30 and 7 days before it expires - once
 * for each, and never for a cause on the server's side or a DNS blip.
 */

const NOW: Date = new Date("2026-12-04T08:00:00.000Z");
const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

const DOMAIN: string = "status.acme.com";

const CNAME_GONE: string =
  "We could not renew the certificate of status.acme.com because its CNAME record could not be verified. The certificate keeps serving until it expires; please check that the record still points to OneUptime.";

const CAA: string =
  'Let\'s Encrypt refused the certificate for status.acme.com: CAA record for acme.com prevents issuance. Add letsencrypt.org to that CAA record (0 issue "letsencrypt.org"), or remove the record.';

function at(offsetInMs: number, from: Date = NOW): Date {
  return new Date(from.getTime() + offsetInMs);
}

// A free certificate with `daysLeft`, whose renewal failed for `failingFor`.
function freeCertificate(data: {
  daysLeft: number;
  failingForInHours?: number | undefined;
  cause?: CertificateOrderFailureCause | undefined;
  error?: string | undefined;
  side?: CertificateOrderFailureSide | undefined;
  now?: Date | undefined;
}): CustomDomainCertificateFacts {
  const now: Date = data.now || NOW;

  return {
    domain: DOMAIN,
    isCustomCertificate: false,
    uploadedCertificateExpiresAt: null,
    certificateExpiresAt: at(data.daysLeft * DAY_IN_MS, NOW),
    orderFailure:
      data.failingForInHours === undefined
        ? null
        : {
            error: data.error || CNAME_GONE,
            cause: data.cause || CertificateOrderFailureCause.CnameRemoved,
            failedAt: at(-HOUR_IN_MS, now),
            firstFailedAt: at(-data.failingForInHours * HOUR_IN_MS, now),
          },
    orderFailureSide:
      data.failingForInHours === undefined
        ? undefined
        : data.side || CertificateOrderFailureSide.DomainOwner,
  };
}

function uploaded(expiresAt: Date): CustomDomainCertificateFacts {
  return {
    domain: DOMAIN,
    isCustomCertificate: true,
    uploadedCertificateExpiresAt: expiresAt,
    certificateExpiresAt: null,
    orderFailure: null,
    orderFailureSide: undefined,
  };
}

// One daily run over one domain: what is found, and what the row keeps.
function runOn(data: {
  facts: CustomDomainCertificateFacts;
  kept: CustomDomainCertificateNotice | null;
  now?: Date | undefined;
  mayTell?: boolean | undefined;
}): CustomDomainCertificateNoticeStep {
  const now: Date = data.now || NOW;

  const step: CustomDomainCertificateNoticeStep =
    CustomDomainCertificateNoticeUtil.next({
      kept: data.kept,
      found: CustomDomainCertificateNoticeUtil.findProblem(data.facts, now),
      facts: data.facts,
      now: now,
      mayTell: data.mayTell ?? true,
    });

  // As the run keeps it: marked told when it tells.
  return step.tell && step.notice
    ? { tell: true, notice: { ...step.notice, toldAt: now.toISOString() } }
    : step;
}

describe("a CNAME record removed while the certificate still serves", () => {
  test("with 20 days left, the owners are told once - the domain, the reason and the date it stops working - and not again the next day", () => {
    const today: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20, failingForInHours: 30 }),
      kept: null,
    });

    expect(today.tell).toBe(true);
    expect(today.notice).toMatchObject({
      state: CustomDomainCertificateNoticeState.CnameRemoved,
      reason: CNAME_GONE,
      stopsWorkingAt: at(20 * DAY_IN_MS).toISOString(),
      foundAt: NOW.toISOString(),
      toldAt: NOW.toISOString(),
    });

    const tomorrow: Date = at(DAY_IN_MS);
    const nextDay: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({
        daysLeft: 20,
        failingForInHours: 54,
        now: tomorrow,
      }),
      kept: today.notice,
      now: tomorrow,
    });

    expect(nextDay.tell).toBe(false);
    expect(nextDay.notice).toEqual(today.notice);
  });

  test("a DNS blip - failing for less than a day - is not told of", () => {
    expect(
      CustomDomainCertificateNoticeUtil.findProblem(
        freeCertificate({
          daysLeft: 20,
          failingForInHours: CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS - 1,
        }),
        NOW,
      ),
    ).toBeNull();
  });

  test("is told whatever the days left, while the certificate serves", () => {
    expect(
      CustomDomainCertificateNoticeUtil.findProblem(
        freeCertificate({ daysLeft: 35, failingForInHours: 30 }),
        NOW,
      )?.state,
    ).toBe(CustomDomainCertificateNoticeState.CnameRemoved);

    // Expired, it serves nobody: the Status column says so.
    expect(
      CustomDomainCertificateNoticeUtil.findProblem(
        freeCertificate({ daysLeft: -1, failingForInHours: 30 }),
        NOW,
      ),
    ).toBeNull();
  });

  test("a failure record lost with Redis does not tell the owners again: the certificate is not renewed", () => {
    const told: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20, failingForInHours: 30 }),
      kept: null,
    });

    // Redis restarted: no failure read.
    const lost: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20 }),
      kept: told.notice,
      now: at(DAY_IN_MS),
    });

    expect(lost).toEqual({ notice: told.notice, tell: false });

    // Failing again, not a day yet, then a day: the same notice, not told again.
    for (const hours of [2, 26]) {
      const now: Date = at(2 * DAY_IN_MS);
      const again: CustomDomainCertificateNoticeStep = runOn({
        facts: freeCertificate({
          daysLeft: 20,
          failingForInHours: hours,
          now: now,
        }),
        kept: told.notice,
        now: now,
      });

      expect(again).toEqual({ notice: told.notice, tell: false });
    }
  });

  test("a renewed certificate ends the notice, and a later failure of it is told afresh", () => {
    const told: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20, failingForInHours: 30 }),
      kept: null,
    });

    const renewed: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 89 }),
      kept: told.notice,
      now: at(DAY_IN_MS),
    });

    expect(renewed).toEqual({ notice: null, tell: false });

    const failingAgain: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 15, failingForInHours: 30 }),
      kept: renewed.notice,
    });

    expect(failingAgain.tell).toBe(true);
  });
});

describe("a free certificate failing to renew", () => {
  test("for a day, for a cause of the project's own, with under 21 days left: told, with the order's reason", () => {
    const found: CustomDomainCertificateProblem | null =
      CustomDomainCertificateNoticeUtil.findProblem(
        freeCertificate({
          daysLeft: CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT - 1,
          failingForInHours: 30,
          cause: CertificateOrderFailureCause.Caa,
          error: CAA,
        }),
        NOW,
      );

    expect(found).toEqual({
      state: CustomDomainCertificateNoticeState.RenewalFailing,
      reason: CAA,
      stopsWorkingAt: at(20 * DAY_IN_MS).toISOString(),
    });
  });

  test("with 21 days or more left, not yet", () => {
    expect(
      CustomDomainCertificateNoticeUtil.findProblem(
        freeCertificate({
          daysLeft: CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT + 1,
          failingForInHours: 30,
          cause: CertificateOrderFailureCause.Caa,
          error: CAA,
        }),
        NOW,
      ),
    ).toBeNull();
  });

  test("for a cause on the server's side, or one nobody could read, never", () => {
    for (const side of [CertificateOrderFailureSide.Server, undefined]) {
      const facts: CustomDomainCertificateFacts = freeCertificate({
        daysLeft: 10,
        failingForInHours: 72,
        cause: CertificateOrderFailureCause.Connection,
        error: "Let's Encrypt could not connect to status.acme.com on port 80.",
        side: side,
      });

      facts.orderFailureSide = side;

      expect(
        CustomDomainCertificateNoticeUtil.findProblem(facts, NOW),
      ).toBeNull();
    }
  });

  test("a told notice ends when the cause turns out to be the server's", () => {
    const told: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({
        daysLeft: 10,
        failingForInHours: 30,
        cause: CertificateOrderFailureCause.Connection,
        error: "Let's Encrypt could not connect to status.acme.com on port 80.",
      }),
      kept: null,
    });

    expect(told.tell).toBe(true);

    expect(
      runOn({
        facts: freeCertificate({
          daysLeft: 10,
          failingForInHours: 54,
          cause: CertificateOrderFailureCause.Connection,
          side: CertificateOrderFailureSide.Server,
        }),
        kept: told.notice,
      }),
    ).toEqual({ notice: null, tell: false });
  });

  test("a new state of the same certificate is told: a CAA record, then the CNAME record removed", () => {
    const caa: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({
        daysLeft: 20,
        failingForInHours: 30,
        cause: CertificateOrderFailureCause.Caa,
        error: CAA,
      }),
      kept: null,
    });

    const cname: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20, failingForInHours: 30 }),
      kept: caa.notice,
      now: at(DAY_IN_MS),
    });

    expect(cname.tell).toBe(true);
    expect(cname.notice?.state).toBe(
      CustomDomainCertificateNoticeState.CnameRemoved,
    );
  });
});

describe("a certificate its owner uploaded", () => {
  const expiresAt: Date = at(40 * DAY_IN_MS);

  test("one email 30 days before it expires and one 7 days before, and none in between or after", () => {
    let kept: CustomDomainCertificateNotice | null = null;
    const toldOn: Array<number> = [];

    // Every day from 40 days before it expires to 2 days after.
    for (let day: number = 0; day <= 42; day++) {
      const now: Date = at(day * DAY_IN_MS);
      const step: CustomDomainCertificateNoticeStep = runOn({
        facts: uploaded(expiresAt),
        kept: kept,
        now: now,
      });

      if (step.tell) {
        toldOn.push(40 - day);
      }

      kept = step.notice;
    }

    expect(toldOn).toEqual([30, 7]);
    expect(kept).toBeNull();
  });

  test("names the date it expires, and what to do", () => {
    const found: CustomDomainCertificateProblem | null =
      CustomDomainCertificateNoticeUtil.findProblem(
        uploaded(at(30 * DAY_IN_MS)),
        NOW,
      );

    expect(found).toEqual({
      state: CustomDomainCertificateNoticeState.UploadedExpiresSoon,
      reason:
        "The certificate uploaded for status.acme.com expires on 2027-01-03 08:00 UTC. Upload a renewed certificate on its Custom Domains page before then.",
      stopsWorkingAt: at(30 * DAY_IN_MS).toISOString(),
    });
  });

  test("a renewed certificate uploaded ends the notice", () => {
    const told: CustomDomainCertificateNoticeStep = runOn({
      facts: uploaded(at(6 * DAY_IN_MS)),
      kept: null,
    });

    expect(told.notice?.state).toBe(
      CustomDomainCertificateNoticeState.UploadedExpiresThisWeek,
    );

    expect(
      runOn({ facts: uploaded(at(365 * DAY_IN_MS)), kept: told.notice }),
    ).toEqual({ notice: null, tell: false });
  });

  test("one whose expiry could not be read is never told of", () => {
    expect(
      CustomDomainCertificateNoticeUtil.findProblem(
        { ...uploaded(NOW), uploadedCertificateExpiresAt: null },
        NOW,
      ),
    ).toBeNull();
  });
});

describe("with the emails off (CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false)", () => {
  test("the row keeps the notice, untold, for Setup health; turned on, the owners are told of it once", () => {
    const off: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({ daysLeft: 20, failingForInHours: 30 }),
      kept: null,
      mayTell: false,
    });

    expect(off.tell).toBe(false);
    expect(off.notice).toMatchObject({
      state: CustomDomainCertificateNoticeState.CnameRemoved,
      toldAt: null,
    });

    // The same certificate, a day on.
    const on: CustomDomainCertificateNoticeStep = runOn({
      facts: freeCertificate({
        daysLeft: 20,
        failingForInHours: 54,
        now: at(DAY_IN_MS),
      }),
      kept: off.notice,
      now: at(DAY_IN_MS),
    });

    expect(on.tell).toBe(true);
    expect(on.notice?.foundAt).toBe(NOW.toISOString());
  });
});

describe("a notice as the row keeps it", () => {
  test("is read back as it was written, and anything else is none", () => {
    const notice: CustomDomainCertificateNotice = {
      state: CustomDomainCertificateNoticeState.RenewalFailing,
      reason: CAA,
      stopsWorkingAt: "2026-12-24T08:00:00.000Z",
      foundAt: NOW.toISOString(),
      toldAt: null,
    };

    expect(
      CustomDomainCertificateNoticeUtil.parse(
        JSON.parse(JSON.stringify(notice)),
      ),
    ).toEqual(notice);

    for (const value of [
      null,
      undefined,
      "renewal-failing",
      { ...notice, state: "gone" },
      { ...notice, stopsWorkingAt: "not a date" },
      { ...notice, reason: 3 },
    ]) {
      expect(CustomDomainCertificateNoticeUtil.parse(value)).toBeNull();
    }
  });

  test("the date a domain stops working is written for English readers", () => {
    expect(formatCertificateNoticeTime("2026-12-24T08:00:00.000Z")).toBe(
      "2026-12-24 08:00 UTC",
    );
  });
});
