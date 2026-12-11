import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

const mockEnterpriseLicenseService: {
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  updateOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findBy: jest.fn<AsyncMockFunction>(),
  updateOneById: jest.fn<AsyncMockFunction>(),
};
const mockEnterpriseLicenseInstanceService: {
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findBy: jest.fn<AsyncMockFunction>(),
};
const mockMailService: {
  sendMail: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  sendMail: jest.fn<AsyncMockFunction>(),
};

jest.mock("Common/Server/Services/EnterpriseLicenseService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseService };
});

jest.mock("Common/Server/Services/EnterpriseLicenseInstanceService", () => {
  return { __esModule: true, default: mockEnterpriseLicenseInstanceService };
});

jest.mock("Common/Server/Services/EnterpriseLicenseActivityService", () => {
  const kit: typeof import("./CustomerAccessTestKit") = jest.requireActual(
    "./CustomerAccessTestKit",
  ) as typeof import("./CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeActivities };
});

jest.mock("Common/Server/Services/EnterpriseLicenseAccessLinkService", () => {
  const kit: typeof import("./CustomerAccessTestKit") = jest.requireActual(
    "./CustomerAccessTestKit",
  ) as typeof import("./CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeAccessLinks };
});

jest.mock("Common/Server/Services/MailService", () => {
  return { __esModule: true, default: mockMailService };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import { ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import ObjectID from "Common/Types/ObjectID";
import CustomerLicenseEmailRun, {
  CustomerLicenseEmailAction,
  decideCustomerLicenseEmail,
  getCustomerLicenseEmailDedupKey,
  MAX_LICENSE_EMAIL_ATTEMPTS,
  RETRY_BUCKET_IN_MS,
} from "../../../../Server/LicenseServer/CustomerAccess/CustomerLicenseEmailRun";
import { LicenseEmailKind } from "../../../../Server/LicenseServer/CustomerAccess/LicenseCustomerEmails";
import {
  fakeAccessLinks,
  fakeActivities,
  resetFakeStores,
  setStoreTime,
  StoredRow,
  tokenOfPageUrl,
} from "./CustomerAccessTestKit";

/*
 * TELLING A CUSTOMER ABOUT THEIR LICENSE AS SOON AS THERE IS NEWS (#13779).
 *
 * A new license is emailed to its contacts, each with a link of their own
 * to the license page; a renewal to its contacts and the master admins of
 * its installations. Each once - however many workers run the job, and
 * however often - and an email nobody got is tried again a few times.
 */

const NOW: Date = new Date("2026-09-02T12:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const LICENSE_ID: string = "00000000-0000-4000-8000-0000000000aa";
const LICENSE_KEY: string = "abcd-license-wxyz";
const EXPIRES_AT: Date = new Date("2027-09-01T00:00:00.000Z");

interface MakeLicenseData {
  id?: string | undefined;
  email?: string | undefined;
  otherContactEmails?: string | undefined;
  isLicenseEmailPending?: boolean | undefined;
  customerNotifiedExpiresAt?: Date | undefined;
  expiresAt?: Date | undefined;
}

const makeLicense: (data?: MakeLicenseData) => EnterpriseLicense = (
  data: MakeLicenseData = {},
): EnterpriseLicense => {
  return Object.assign(new EnterpriseLicense(), {
    _id: data.id || LICENSE_ID,
    companyName: "Acme Inc",
    email: "email" in data ? data.email : "buyer@acme.com",
    otherContactEmails:
      "otherContactEmails" in data ? data.otherContactEmails : "it@acme.com",
    licenseKey: LICENSE_KEY,
    expiresAt: "expiresAt" in data ? data.expiresAt : EXPIRES_AT,
    isEvaluationLicense: false,
    userLimit: 100,
    isLicenseEmailPending: data.isLicenseEmailPending ?? true,
    customerNotifiedExpiresAt: data.customerNotifiedExpiresAt,
  });
};

const succeeded: { isSuccess: () => boolean } = {
  isSuccess: (): boolean => {
    return true;
  },
};

const refused: { isSuccess: () => boolean } = {
  isSuccess: (): boolean => {
    return false;
  },
};

interface SentEmail {
  to: string;
  subject: string;
  templateType: EmailTemplateType;
  vars: Record<string, string>;
}

const sentEmails: () => Array<SentEmail> = (): Array<SentEmail> => {
  return mockMailService.sendMail.mock.calls.map(
    (args: Array<unknown>): SentEmail => {
      const mail: {
        toEmail: { toString: () => string };
        subject: string;
        templateType: EmailTemplateType;
        vars: Record<string, string>;
      } = args[0] as never;

      return {
        to: mail.toEmail.toString(),
        subject: mail.subject,
        templateType: mail.templateType,
        vars: mail.vars,
      };
    },
  );
};

const markedTold: () => Array<Record<string, unknown>> = (): Array<
  Record<string, unknown>
> => {
  return mockEnterpriseLicenseService.updateOneById.mock.calls.map(
    (args: Array<unknown>): Record<string, unknown> => {
      return (args[0] as { data: Record<string, unknown> }).data;
    },
  );
};

beforeEach(() => {
  jest.clearAllMocks();
  resetFakeStores();
  setStoreTime(NOW);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  mockMailService.sendMail.mockResolvedValue(succeeded);
  mockEnterpriseLicenseService.updateOneById.mockResolvedValue(undefined);
  mockEnterpriseLicenseService.findBy.mockResolvedValue([]);
  mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
    { masterAdminEmails: ["admin@acme.com", "BUYER@acme.com"] },
  ]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a license needs now", () => {
  test("nothing without an expiry", () => {
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: true,
        expiresAt: undefined,
        contactCount: 1,
      }),
    ).toBe(CustomerLicenseEmailAction.Nothing);
  });

  test("a license waiting for its email is sent it once it has someone to send it to", () => {
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: true,
        expiresAt: EXPIRES_AT,
        contactCount: 2,
      }),
    ).toBe(CustomerLicenseEmailAction.SendLicenseEmail);
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: true,
        expiresAt: EXPIRES_AT,
        contactCount: 0,
      }),
    ).toBe(CustomerLicenseEmailAction.WaitForContacts);
  });

  test("a license the job has never seen starts from the expiry it has", () => {
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: null,
        expiresAt: EXPIRES_AT,
        contactCount: 1,
      }),
    ).toBe(CustomerLicenseEmailAction.StartFromExpiry);
  });

  test("an expiry more than a day later than the one the customer knows is a renewal", () => {
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: EXPIRES_AT,
        expiresAt: new Date(EXPIRES_AT.getTime() + 365 * DAY_IN_MS),
        contactCount: 1,
      }),
    ).toBe(CustomerLicenseEmailAction.SendRenewalEmail);
  });

  test("an expiry moved earlier, or by a day or less, is a correction: taken without an email", () => {
    for (const movedBy of [-30 * DAY_IN_MS, -1, 1, DAY_IN_MS]) {
      expect({
        movedBy,
        action: decideCustomerLicenseEmail({
          isLicenseEmailPending: false,
          customerNotifiedExpiresAt: EXPIRES_AT,
          expiresAt: new Date(EXPIRES_AT.getTime() + movedBy),
          contactCount: 1,
        }),
      }).toEqual({ movedBy, action: CustomerLicenseEmailAction.MoveToExpiry });
    }
  });

  test("the expiry the customer knows: nothing", () => {
    expect(
      decideCustomerLicenseEmail({
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: new Date(EXPIRES_AT.getTime()),
        expiresAt: EXPIRES_AT,
        contactCount: 1,
      }),
    ).toBe(CustomerLicenseEmailAction.Nothing);
  });
});

describe("the key a license email is claimed with", () => {
  test("names the email, the expiry and the quarter hour", () => {
    expect(
      getCustomerLicenseEmailDedupKey({
        kind: LicenseEmailKind.Ready,
        expiresAt: EXPIRES_AT,
        now: NOW,
      }),
    ).toBe(
      `LicenseEmail:2027-09-01T00:00:00.000Z:${Math.floor(NOW.getTime() / RETRY_BUCKET_IN_MS)}`,
    );
    expect(
      getCustomerLicenseEmailDedupKey({
        kind: LicenseEmailKind.Renewed,
        expiresAt: EXPIRES_AT,
        now: NOW,
      }),
    ).toMatch(/^RenewalEmail:2027-09-01T00:00:00.000Z:\d+$/);
  });

  test("is the same all quarter hour, and new the next", () => {
    const key: (now: Date) => string = (now: Date): string => {
      return getCustomerLicenseEmailDedupKey({
        kind: LicenseEmailKind.Ready,
        expiresAt: EXPIRES_AT,
        now,
      });
    };

    expect(key(new Date(NOW.getTime() + 60 * 1000))).toBe(key(NOW));
    expect(key(new Date(NOW.getTime() + RETRY_BUCKET_IN_MS))).not.toBe(
      key(NOW),
    );
  });
});

describe("a new license's email", () => {
  test("goes to each contact, with a link of their own to the license page", async () => {
    const action: CustomerLicenseEmailAction =
      await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    expect(action).toBe(CustomerLicenseEmailAction.SendLicenseEmail);

    const emails: Array<SentEmail> = sentEmails();

    expect(
      emails.map((email: SentEmail): string => {
        return email.to;
      }),
    ).toEqual(["buyer@acme.com", "it@acme.com"]);

    for (const email of emails) {
      expect(email.templateType).toBe(EmailTemplateType.EnterpriseLicenseReady);
      expect(email.subject).toBe(
        "Your OneUptime Enterprise license for Acme Inc is ready",
      );
      expect(email.vars["requestLinkUrl"]).toMatch(
        /\/accounts\/enterprise-license$/,
      );
      expect(email.vars["linkValidDays"]).toBe(
        String(ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS),
      );
      expect(email.vars["recipientReason"]).toContain(
        "you are a contact for this OneUptime Enterprise license",
      );
    }

    const tokens: Array<string> = emails.map((email: SentEmail): string => {
      return tokenOfPageUrl(email.vars["licensePageUrl"]!);
    });

    expect(tokens[0]).toMatch(/^[0-9a-f]{64}$/);
    expect(tokens[0]).not.toBe(tokens[1]);

    // Each link is kept as its hash only, for its contact, for two weeks.
    expect(
      fakeAccessLinks.rows.map((row: StoredRow): Record<string, unknown> => {
        return {
          email: String(row["email"]),
          tokenHash: row["tokenHash"],
          expiresAt: (row["expiresAt"] as Date).toISOString(),
        };
      }),
    ).toEqual(
      emails.map((email: SentEmail, index: number): Record<string, unknown> => {
        return {
          email: email.to,
          tokenHash: crypto
            .createHash("sha256")
            .update(tokens[index]!, "utf8")
            .digest("hex"),
          expiresAt: new Date(
            NOW.getTime() +
              ENTERPRISE_LICENSE_PAGE_LINK_VALID_FOR_DAYS * DAY_IN_MS,
          ).toISOString(),
        };
      }),
    );
    expect(JSON.stringify(fakeAccessLinks.rows)).not.toContain(tokens[0]);
  });

  test("never holds the license key: the page shows it, to whoever opens their link", async () => {
    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    const mailed: string = JSON.stringify(mockMailService.sendMail.mock.calls);

    expect(mailed).not.toContain(LICENSE_KEY);
    expect(sentEmails()[0]!.vars["licenseKey"]).toBe("abcd••••wxyz");
  });

  test("goes to the contacts only: the master admins get no link to the page", async () => {
    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    expect(
      sentEmails().map((email: SentEmail): string => {
        return email.to;
      }),
    ).not.toContain("admin@acme.com");
  });

  test("is recorded as sent, to whom, and the license no longer waits for it", async () => {
    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    expect(fakeActivities.rows).toHaveLength(1);
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.LicenseEmail,
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
      recipients: ["buyer@acme.com", "it@acme.com"],
      dedupKey: getCustomerLicenseEmailDedupKey({
        kind: LicenseEmailKind.Ready,
        expiresAt: EXPIRES_AT,
        now: NOW,
      }),
    });
    expect(markedTold()).toEqual([
      { isLicenseEmailPending: false, customerNotifiedExpiresAt: EXPIRES_AT },
    ]);
  });

  test("a second worker in the same quarter hour sends nothing", async () => {
    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);
    await CustomerLicenseEmailRun.runFor(
      makeLicense(),
      new Date(NOW.getTime() + 60 * 1000),
    );

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(2);
    expect(fakeActivities.rows).toHaveLength(1);
    expect(mockEnterpriseLicenseService.updateOneById).toHaveBeenCalledTimes(1);
  });

  test("a license with nobody to send it to waits, and nothing is sent or recorded", async () => {
    const action: CustomerLicenseEmailAction =
      await CustomerLicenseEmailRun.runFor(
        makeLicense({ email: undefined, otherContactEmails: undefined }),
        NOW,
      );

    expect(action).toBe(CustomerLicenseEmailAction.WaitForContacts);
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(fakeActivities.rows).toEqual([]);
    expect(mockEnterpriseLicenseService.updateOneById).not.toHaveBeenCalled();
  });

  test("one the mail service refused to everyone is tried again each quarter hour, then no longer waited for", async () => {
    mockMailService.sendMail.mockResolvedValue(refused);

    for (
      let attempt: number = 1;
      attempt <= MAX_LICENSE_EMAIL_ATTEMPTS;
      attempt++
    ) {
      const at: Date = new Date(
        NOW.getTime() + (attempt - 1) * RETRY_BUCKET_IN_MS,
      );
      setStoreTime(at);

      await CustomerLicenseEmailRun.runFor(makeLicense(), at);

      expect({
        attempt,
        told: mockEnterpriseLicenseService.updateOneById.mock.calls.length,
      }).toEqual({
        attempt,
        told: attempt < MAX_LICENSE_EMAIL_ATTEMPTS ? 0 : 1,
      });
    }

    expect(
      fakeActivities.rows.map((row: StoredRow): unknown => {
        return row["deliveryStatus"];
      }),
    ).toEqual(
      new Array(MAX_LICENSE_EMAIL_ATTEMPTS).fill(
        EnterpriseLicenseEmailDelivery.Failed,
      ),
    );
  });

  test("one only some contacts got is recorded as partly sent, and not sent again", async () => {
    mockMailService.sendMail
      .mockResolvedValueOnce(succeeded)
      .mockResolvedValueOnce(refused);

    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    expect(fakeActivities.rows[0]!["deliveryStatus"]).toBe(
      EnterpriseLicenseEmailDelivery.PartlySent,
    );
    expect(markedTold()).toHaveLength(1);
  });

  test("a send that throws counts as refused, and the rest are still sent", async () => {
    mockMailService.sendMail
      .mockRejectedValueOnce(new Error("SMTP down"))
      .mockResolvedValueOnce(succeeded);

    await CustomerLicenseEmailRun.runFor(makeLicense(), NOW);

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(2);
    expect(fakeActivities.rows[0]!["deliveryStatus"]).toBe(
      EnterpriseLicenseEmailDelivery.PartlySent,
    );
  });
});

describe("a renewal", () => {
  const renewed: () => EnterpriseLicense = (): EnterpriseLicense => {
    return makeLicense({
      isLicenseEmailPending: false,
      customerNotifiedExpiresAt: EXPIRES_AT,
      expiresAt: new Date(EXPIRES_AT.getTime() + 365 * DAY_IN_MS),
    });
  };

  test("is emailed to the contacts, with their links, and to the installations' master admins, without one", async () => {
    const action: CustomerLicenseEmailAction =
      await CustomerLicenseEmailRun.runFor(renewed(), NOW);

    expect(action).toBe(CustomerLicenseEmailAction.SendRenewalEmail);

    const emails: Array<SentEmail> = sentEmails();
    const renewedUntil: string = OneUptimeDate.getDateAsFormattedString(
      new Date(EXPIRES_AT.getTime() + 365 * DAY_IN_MS),
      { onlyShowDate: true },
    );

    // A contact who is also a master admin is emailed once, as a contact.
    expect(
      emails.map((email: SentEmail): [string, boolean] => {
        return [email.to, Boolean(email.vars["licensePageUrl"])];
      }),
    ).toEqual([
      ["buyer@acme.com", true],
      ["it@acme.com", true],
      ["admin@acme.com", false],
    ]);

    for (const email of emails) {
      expect(email.templateType).toBe(
        EmailTemplateType.EnterpriseLicenseRenewed,
      );
      expect(email.subject).toBe(
        `Your OneUptime Enterprise license for Acme Inc is renewed until ${renewedUntil}`,
      );
      expect(email.vars["requestLinkUrl"]).toMatch(
        /\/accounts\/enterprise-license$/,
      );
    }

    expect(emails[2]!.vars["recipientReason"]).toContain(
      "you are a master admin of a OneUptime installation that uses this license",
    );
    expect(fakeAccessLinks.rows).toHaveLength(2);
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.RenewalEmail,
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
    });
    expect(markedTold()).toEqual([
      {
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: new Date(
          EXPIRES_AT.getTime() + 365 * DAY_IN_MS,
        ),
      },
    ]);
  });

  test("of a license the job has never seen is not one: it starts from the expiry, and nobody is emailed", async () => {
    const action: CustomerLicenseEmailAction =
      await CustomerLicenseEmailRun.runFor(
        makeLicense({ isLicenseEmailPending: false }),
        NOW,
      );

    expect(action).toBe(CustomerLicenseEmailAction.StartFromExpiry);
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(markedTold()).toEqual([
      { isLicenseEmailPending: false, customerNotifiedExpiresAt: EXPIRES_AT },
    ]);
  });

  test("a corrected expiry is taken as it is, without an email", async () => {
    const corrected: Date = new Date(EXPIRES_AT.getTime() - 3 * DAY_IN_MS);
    const action: CustomerLicenseEmailAction =
      await CustomerLicenseEmailRun.runFor(
        makeLicense({
          isLicenseEmailPending: false,
          customerNotifiedExpiresAt: EXPIRES_AT,
          expiresAt: corrected,
        }),
        NOW,
      );

    expect(action).toBe(CustomerLicenseEmailAction.MoveToExpiry);
    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(markedTold()).toEqual([
      { isLicenseEmailPending: false, customerNotifiedExpiresAt: corrected },
    ]);
  });
});

describe("a run", () => {
  test("reads the licenses waiting, never seen, or in force, and each once", async () => {
    const waiting: EnterpriseLicense = makeLicense();
    const otherId: string = "00000000-0000-4000-8000-0000000000bb";

    mockEnterpriseLicenseService.findBy
      .mockResolvedValueOnce([waiting])
      .mockResolvedValueOnce([
        makeLicense({ id: otherId, isLicenseEmailPending: false }),
      ])
      .mockResolvedValueOnce([waiting]);

    const runFor: ReturnType<typeof jest.spyOn> = jest.spyOn(
      CustomerLicenseEmailRun,
      "runFor",
    );

    await CustomerLicenseEmailRun.run(NOW);

    expect(mockEnterpriseLicenseService.findBy).toHaveBeenCalledTimes(3);
    expect(
      runFor.mock.calls.map((args: Array<unknown>): string => {
        return (args[0] as EnterpriseLicense).id!.toString();
      }),
    ).toEqual([LICENSE_ID, otherId]);

    const queries: Array<Record<string, unknown>> =
      mockEnterpriseLicenseService.findBy.mock.calls.map(
        (args: Array<unknown>): Record<string, unknown> => {
          return (args[0] as { query: Record<string, unknown> }).query;
        },
      );

    expect(queries[0]).toEqual({ isLicenseEmailPending: true });
    expect(Object.keys(queries[1]!).sort()).toEqual([
      "customerNotifiedExpiresAt",
      "expiresAt",
      "isLicenseEmailPending",
    ]);
    expect(Object.keys(queries[2]!).sort()).toEqual([
      "customerNotifiedExpiresAt",
      "expiresAt",
      "isLicenseEmailPending",
    ]);
  });

  test("one license that fails does not stop the others", async () => {
    const otherId: string = "00000000-0000-4000-8000-0000000000bb";

    mockEnterpriseLicenseService.findBy
      .mockResolvedValueOnce([makeLicense(), makeLicense({ id: otherId })])
      .mockResolvedValue([]);
    mockEnterpriseLicenseService.updateOneById.mockRejectedValueOnce(
      new Error("database went away"),
    );

    await CustomerLicenseEmailRun.run(NOW);

    expect(
      fakeActivities.rows.map((row: StoredRow): string => {
        return String(row["enterpriseLicenseId"]);
      }),
    ).toEqual([LICENSE_ID, new ObjectID(otherId).toString()]);
    expect(mockEnterpriseLicenseService.updateOneById).toHaveBeenCalledTimes(2);
  });
});
