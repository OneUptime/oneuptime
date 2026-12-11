import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type CronHandler = () => Promise<void>;

interface CapturedJob {
  options: Record<string, unknown>;
  handler: CronHandler;
}

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

const mockCapturedJobs: Record<string, CapturedJob> = {};
const mockEnterpriseLicenseService: {
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findBy: jest.fn<AsyncMockFunction>(),
};
const mockEnterpriseLicenseInstanceService: {
  findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findBy: jest.fn<AsyncMockFunction>(),
};
const mockGlobalConfigService: {
  findOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  findOneById: jest.fn<AsyncMockFunction>(),
};
const mockMailService: {
  sendMail: ReturnType<typeof jest.fn<AsyncMockFunction>>;
} = {
  sendMail: jest.fn<AsyncMockFunction>(),
};

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: Record<string, unknown>,
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = { options, handler: runFunction };
      },
    ),
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    IsBillingEnabled: true,
    IsDevelopment: false,
  };
});

jest.mock("Common/Server/Services/EnterpriseLicenseService", () => {
  return {
    __esModule: true,
    default: mockEnterpriseLicenseService,
  };
});

jest.mock("Common/Server/Services/EnterpriseLicenseInstanceService", () => {
  return {
    __esModule: true,
    default: mockEnterpriseLicenseInstanceService,
  };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: mockGlobalConfigService,
  };
});

jest.mock("Common/Server/Services/MailService", () => {
  return {
    __esModule: true,
    default: mockMailService,
  };
});

jest.mock("Common/Server/Services/EnterpriseLicenseActivityService", () => {
  const kit: typeof import("./CustomerAccess/CustomerAccessTestKit") =
    jest.requireActual(
      "./CustomerAccess/CustomerAccessTestKit",
    ) as typeof import("./CustomerAccess/CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeActivities };
});

jest.mock("Common/Server/Services/EnterpriseLicenseAccessLinkService", () => {
  const kit: typeof import("./CustomerAccess/CustomerAccessTestKit") =
    jest.requireActual(
      "./CustomerAccess/CustomerAccessTestKit",
    ) as typeof import("./CustomerAccess/CustomerAccessTestKit");

  return { __esModule: true, default: kit.fakeAccessLinks };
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

import "../../../Server/LicenseServer/Jobs/SendLicenseNotificationEmails";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import OneUptimeDate from "Common/Types/Date";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePeriods";
import EnterpriseLicenseUserCountSource from "Common/Types/EnterpriseLicense/EnterpriseLicenseUserCountSource";
import { EVERY_DAY } from "Common/Utils/CronTime";
import fs from "fs";
import path from "path";
import {
  fakeAccessLinks,
  fakeActivities,
  resetFakeStores,
  setStoreTime,
  StoredRow,
  tokenOfPageUrl,
} from "./CustomerAccess/CustomerAccessTestKit";

/*
 * THE REMINDERS AN ENTERPRISE LICENSE'S CUSTOMER GETS, ONCE A DAY (#13779).
 *
 * The license's contacts, each with a link of their own to the license
 * page; the master admins its installations report, and OneUptime's own
 * copy, without one. Its expiry: a few reminders, each once for each expiry
 * date. Its user limit: at most once a week while it is over it.
 */

const JOB_NAME: string = "EnterpriseLicense:SendLicenseNotificationEmails";
const TEMPLATES_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "packages",
  "App",
  "FeatureSet",
  "Notification",
  "Templates",
);
const NOW: Date = new Date("2026-09-02T08:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const LICENSE_KEY: string = "abcd-license-wxyz";

const at: (days: number, hours?: number) => Date = (
  days: number,
  hours: number = 0,
): Date => {
  return new Date(NOW.getTime() + days * DAY_IN_MS + hours * 60 * 60 * 1000);
};

let currentTime: Date = NOW;

const runTick: (time?: Date) => Promise<void> = async (
  time?: Date,
): Promise<void> => {
  if (time) {
    currentTime = time;
    setStoreTime(time);
  }

  const job: CapturedJob | undefined = mockCapturedJobs[JOB_NAME];

  if (!job) {
    throw new Error(`${JOB_NAME} did not register a cron handler.`);
  }

  await job.handler();
};

interface MakeLicenseData {
  id?: string | undefined;
  currentUserCount?: number | undefined;
  userLimit?: number | undefined;
  userCountUpdatedAt?: Date | undefined;
  userCountSource?: EnterpriseLicenseUserCountSource | undefined;
  legacyUserCount?: number | undefined;
  legacyUserCountUpdatedAt?: Date | undefined;
  expiresAt?: Date | undefined;
  email?: string | undefined;
  otherContactEmails?: string | undefined;
  isEvaluationLicense?: boolean | undefined;
}

const makeLicense: (data: MakeLicenseData) => EnterpriseLicense = (
  data: MakeLicenseData,
): EnterpriseLicense => {
  return Object.assign(new EnterpriseLicense(), {
    _id: data.id || "00000000-0000-4000-8000-0000000000aa",
    companyName: "Acme Inc",
    licenseKey: LICENSE_KEY,
    currentUserCount: data.currentUserCount ?? 1,
    userLimit: data.userLimit ?? 10,
    userCountUpdatedAt: data.userCountUpdatedAt,
    userCountSource: data.userCountSource,
    legacyUserCount: data.legacyUserCount,
    legacyUserCountUpdatedAt: data.legacyUserCountUpdatedAt,
    expiresAt: data.expiresAt,
    email: data.email,
    otherContactEmails: data.otherContactEmails,
    isEvaluationLicense: Boolean(data.isEvaluationLicense),
  });
};

interface MakeInstanceData {
  createdAt?: Date | undefined;
  lastReportedAt?: Date | undefined;
  userCount?: number | undefined;
  masterAdminEmails?: Array<string> | undefined;
}

const makeInstance: (data: MakeInstanceData) => EnterpriseLicenseInstance = (
  data: MakeInstanceData,
): EnterpriseLicenseInstance => {
  return {
    createdAt: data.createdAt || OneUptimeDate.addRemoveDays(NOW, -1),
    lastReportedAt: data.lastReportedAt,
    userCount: data.userCount,
    masterAdminEmails: data.masterAdminEmails || ["admin@acme.com"],
  } as unknown as EnterpriseLicenseInstance;
};

interface SentEmail {
  to: string;
  subject: string;
  templateType: EmailTemplateType;
  vars: Record<string, string>;
}

const sentEmails: (templateType?: EmailTemplateType) => Array<SentEmail> = (
  templateType?: EmailTemplateType,
): Array<SentEmail> => {
  return mockMailService.sendMail.mock.calls
    .map((args: Array<unknown>): SentEmail => {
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
    })
    .filter((email: SentEmail): boolean => {
      return !templateType || email.templateType === templateType;
    });
};

const reminders: () => Array<SentEmail> = (): Array<SentEmail> => {
  return sentEmails(EmailTemplateType.EnterpriseLicenseExpiryReminder);
};

// The variables a template reads: `name=variable` and `{{variable}}`.
const variablesOfTemplate: (templateName: string) => Array<string> = (
  templateName: string,
): Array<string> => {
  const template: string = fs.readFileSync(
    path.join(TEMPLATES_DIR, `${templateName}.hbs`),
    "utf8",
  );

  return Array.from(
    new Set([
      ...Array.from(
        template.matchAll(/\b[a-zA-Z]+=\(?(?:concat )?([a-zA-Z]+)\b/g),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
      ...Array.from(
        template.matchAll(/\{\{\s*([a-zA-Z]+)\s*\}\}/g),
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      ),
    ]),
  ).sort();
};

beforeEach(() => {
  jest.clearAllMocks();
  resetFakeStores();
  currentTime = NOW;
  setStoreTime(NOW);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return currentTime;
  });

  mockGlobalConfigService.findOneById.mockResolvedValue({});
  mockMailService.sendMail.mockResolvedValue({
    isSuccess: (): boolean => {
      return true;
    },
  });
  mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
    makeInstance({}),
  ]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("EnterpriseLicense:SendLicenseNotificationEmails", () => {
  test("runs once a day, in the morning in Europe and at night in the Americas: 08:00 UTC", () => {
    expect(mockCapturedJobs[JOB_NAME]!.options).toEqual({
      schedule: EVERY_DAY,
      runOnStartup: false,
    });
    expect(EVERY_DAY).toBe("0 8 * * *");
  });
});

describe("the user limit email: which count", () => {
  test("preserves an over-limit legacy count when the only row is a registration without usage", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({ currentUserCount: 12, userLimit: 10 }),
    ]);

    await runTick();

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(1);
    expect(mockMailService.sendMail).toHaveBeenCalledWith(
      expect.objectContaining({
        templateType: EmailTemplateType.EnterpriseLicenseUserLimitBreach,
        vars: expect.objectContaining({
          currentUserCount: "12",
          userLimit: "10",
          usersOverLimit: "2",
        }),
      }),
    );
  });

  test("uses instance aggregation after an instance has submitted usage", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({ currentUserCount: 50, userLimit: 10 }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
      makeInstance({
        lastReportedAt: OneUptimeDate.addRemoveDays(NOW, -1),
        userCount: 12,
      }),
    ]);

    await runTick();

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(1);
    expect(mockMailService.sendMail).toHaveBeenCalledWith(
      expect.objectContaining({
        templateType: EmailTemplateType.EnterpriseLicenseUserLimitBreach,
        vars: expect.objectContaining({
          currentUserCount: "12",
          userLimit: "10",
          usersOverLimit: "2",
        }),
      }),
    );
  });

  test("uses a fresh legacy heartbeat after every modern instance becomes stale", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        currentUserCount: 12,
        userLimit: 10,
        userCountUpdatedAt: OneUptimeDate.addRemoveDays(NOW, -7),
        userCountSource: EnterpriseLicenseUserCountSource.Instance,
        legacyUserCount: 12,
        legacyUserCountUpdatedAt: OneUptimeDate.addRemoveDays(NOW, -1),
      }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
      makeInstance({
        lastReportedAt: OneUptimeDate.addRemoveDays(NOW, -7),
        userCount: 50,
      }),
    ]);

    await runTick();

    expect(mockMailService.sendMail).toHaveBeenCalledWith(
      expect.objectContaining({
        templateType: EmailTemplateType.EnterpriseLicenseUserLimitBreach,
        vars: expect.objectContaining({
          currentUserCount: "12",
          usersOverLimit: "2",
        }),
      }),
    );
  });

  test("does not bill an inactive modern aggregate because a different instance just registered", async () => {
    const inactiveAt: Date = OneUptimeDate.addRemoveDays(NOW, -7);

    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        currentUserCount: 12,
        userLimit: 10,
        userCountUpdatedAt: inactiveAt,
        userCountSource: EnterpriseLicenseUserCountSource.Instance,
      }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
      makeInstance({ lastReportedAt: inactiveAt, userCount: 12 }),
      makeInstance({ createdAt: OneUptimeDate.addRemoveDays(NOW, -1) }),
    ]);

    await runTick();

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
  });

  test("drops stale legacy usage at the exact one-week boundary", async () => {
    const inactiveAt: Date = OneUptimeDate.addRemoveDays(NOW, -7);

    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        currentUserCount: 12,
        userLimit: 10,
        userCountUpdatedAt: inactiveAt,
      }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
      makeInstance({ createdAt: inactiveAt }),
    ]);

    await runTick();

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(mockEnterpriseLicenseService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({ userCountUpdatedAt: true }),
      }),
    );
  });

  test("evaluates each license after earlier notification sends have completed", async () => {
    const beforeBoundary: Date = new Date("2026-09-02T07:59:59.000Z");
    const afterBoundary: Date = new Date("2026-09-02T08:00:01.000Z");
    currentTime = beforeBoundary;

    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({ currentUserCount: 12, userLimit: 10 }),
      makeLicense({
        id: "00000000-0000-4000-8000-0000000000bb",
        currentUserCount: 12,
        userLimit: 10,
        userCountSource: EnterpriseLicenseUserCountSource.Instance,
      }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy
      .mockResolvedValueOnce([
        makeInstance({
          lastReportedAt: OneUptimeDate.addRemoveDays(beforeBoundary, -1),
          userCount: 12,
        }),
      ])
      .mockResolvedValueOnce([
        makeInstance({
          lastReportedAt: new Date("2026-08-26T08:00:00.000Z"),
          userCount: 12,
        }),
      ]);
    mockMailService.sendMail.mockImplementation(
      async (): Promise<{ isSuccess: () => boolean }> => {
        // The first license's serial email send crosses the next boundary.
        currentTime = afterBoundary;
        return {
          isSuccess: (): boolean => {
            return true;
          },
        };
      },
    );

    await runTick();

    expect(mockMailService.sendMail).toHaveBeenCalledTimes(1);
  });
});

describe("the user limit email: who, and how often", () => {
  beforeEach(() => {
    mockGlobalConfigService.findOneById.mockResolvedValue({
      enterpriseLicenseNotificationEmail: "licenses@oneuptime.com",
    });
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        currentUserCount: 12,
        userLimit: 10,
        email: "buyer@acme.com",
      }),
    ]);
  });

  test("goes to the contacts with their link, and to the master admins and OneUptime's copy without", async () => {
    await runTick();

    expect(
      sentEmails().map((email: SentEmail): [string, boolean] => {
        return [email.to, Boolean(email.vars["licensePageUrl"])];
      }),
    ).toEqual([
      ["buyer@acme.com", true],
      ["admin@acme.com", false],
      ["licenses@oneuptime.com", false],
    ]);
    expect(sentEmails()[0]!.subject).toBe(
      "[Action Required] OneUptime Enterprise license for Acme Inc is over its user limit",
    );
  });

  test("once a week on the same weekday, however many days the license stays over", async () => {
    // Its installation reports 12 users every day.
    mockEnterpriseLicenseInstanceService.findBy.mockImplementation(
      async (): Promise<unknown> => {
        return [
          makeInstance({
            lastReportedAt: new Date(currentTime.getTime() - 60 * 60 * 1000),
            userCount: 12,
          }),
        ];
      },
    );

    const sentOn: Array<number> = [];

    for (let day: number = 0; day < 15; day++) {
      const before: number = sentEmails().length;

      // Each run takes a little longer than the one before.
      await runTick(at(day, day / 100));

      if (sentEmails().length > before) {
        sentOn.push(day);
      }
    }

    expect(sentOn).toEqual([0, 7, 14]);
    expect(
      fakeActivities.rows.filter((row: StoredRow): boolean => {
        return (
          row["activityType"] === EnterpriseLicenseActivityType.UserLimitEmail
        );
      }),
    ).toHaveLength(3);
  });

  test("a rerun of the same day's job sends nothing twice", async () => {
    await runTick();
    await runTick(at(0, 2));

    expect(sentEmails()).toHaveLength(3);
  });
});

describe("the expiry reminders", () => {
  beforeEach(() => {
    mockGlobalConfigService.findOneById.mockResolvedValue({
      enterpriseLicenseNotificationEmail: "licenses@oneuptime.com",
    });
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([
      makeInstance({ masterAdminEmails: ["admin@acme.com"] }),
    ]);
  });

  const licenseExpiring: (expiresAt: Date, extra?: MakeLicenseData) => void = (
    expiresAt: Date,
    extra: MakeLicenseData = {},
  ): void => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        expiresAt,
        email: "buyer@acme.com",
        otherContactEmails: "it@acme.com",
        ...extra,
      }),
    ]);
  };

  test("two weeks before: the contacts with their own links, the master admins and OneUptime's copy without", async () => {
    licenseExpiring(at(14));

    await runTick();

    const emails: Array<SentEmail> = reminders();

    expect(
      emails.map((email: SentEmail): [string, boolean] => {
        return [email.to, Boolean(email.vars["licensePageUrl"])];
      }),
    ).toEqual([
      ["buyer@acme.com", true],
      ["it@acme.com", true],
      ["admin@acme.com", false],
      ["licenses@oneuptime.com", false],
    ]);

    for (const email of emails) {
      expect(email.subject).toBe(
        "[Reminder] OneUptime Enterprise license for Acme Inc expires in 14 days",
      );
      expect(email.vars["requestLinkUrl"]).toMatch(
        /\/accounts\/enterprise-license$/,
      );
      expect(email.vars["licenseKey"]).toBe("abcd••••wxyz");
    }

    expect(tokenOfPageUrl(emails[0]!.vars["licensePageUrl"]!)).not.toBe(
      tokenOfPageUrl(emails[1]!.vars["licensePageUrl"]!),
    );
    expect(fakeAccessLinks.rows).toHaveLength(2);
    expect(JSON.stringify(mockMailService.sendMail.mock.calls)).not.toContain(
      LICENSE_KEY,
    );
    expect(
      emails.map((email: SentEmail): string => {
        return email.vars["recipientReason"]!;
      }),
    ).toEqual([
      expect.stringContaining("you are a contact"),
      expect.stringContaining("you are a contact"),
      expect.stringContaining("you are a master admin"),
      expect.stringContaining("a copy of this email"),
    ]);
  });

  test("is recorded once for its stage and expiry, with who it went to", async () => {
    const expiresAt: Date = at(14);
    licenseExpiring(expiresAt);

    await runTick();

    const recorded: Array<StoredRow> = fakeActivities.rows.filter(
      (row: StoredRow): boolean => {
        return (
          row["activityType"] === EnterpriseLicenseActivityType.ExpiryReminder
        );
      },
    );

    expect(recorded).toHaveLength(1);
    expect(recorded[0]).toMatchObject({
      reminderStage: "TwoWeeks",
      dedupKey: `ExpiryReminder:TwoWeeks:${expiresAt.toISOString()}`,
      deliveryStatus: EnterpriseLicenseEmailDelivery.Sent,
      recipients: [
        "buyer@acme.com",
        "it@acme.com",
        "admin@acme.com",
        "licenses@oneuptime.com",
      ],
    });
  });

  test("the next day's run, and a rerun the same day, send nothing more: each stage goes once", async () => {
    licenseExpiring(at(14));

    await runTick();
    await runTick(at(0, 3));
    await runTick(at(1));

    expect(reminders()).toHaveLength(4);
  });

  test("between stages, nothing is sent", async () => {
    licenseExpiring(at(10));

    await runTick();

    expect(reminders()).toEqual([]);
  });

  test("the first notice follows Settings' reminder days", async () => {
    mockGlobalConfigService.findOneById.mockResolvedValue({
      enterpriseLicenseExpiryReminderDays: 30,
    });
    licenseExpiring(at(30));

    await runTick();

    expect(reminders()[0]!.subject).toBe(
      "[Reminder] OneUptime Enterprise license for Acme Inc expires in 30 days",
    );
  });

  test("by default the first notice is 45 days before", async () => {
    licenseExpiring(at(45));

    await runTick();

    expect(reminders()[0]!.subject).toBe(
      "[Reminder] OneUptime Enterprise license for Acme Inc expires in 45 days",
    );
  });

  test("an evaluation license's reminder says the evaluation ends, and how to keep it", async () => {
    licenseExpiring(at(7), { isEvaluationLicense: true });

    await runTick();

    const email: SentEmail = reminders()[0]!;

    expect(email.subject).toBe(
      "[Reminder] OneUptime Enterprise evaluation for Acme Inc ends in 7 days",
    );
    expect(email.vars["expiryStatusMessage"]).toContain(
      "talk to us about a license before then",
    );
  });

  test("on the day it expires: the instances keep running, and every enterprise feature until the grace period ends", async () => {
    licenseExpiring(at(0, -1));

    await runTick();

    const email: SentEmail = reminders()[0]!;

    expect(email.subject).toBe(
      "[Action Required] OneUptime Enterprise license for Acme Inc has expired",
    );
    expect(email.vars["expiryStatus"]).toBe("Expired today");
    expect(email.vars["expiryStatusMessage"]).toContain(
      `every enterprise feature stays on until its ${ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS}-day grace period ends on`,
    );
    expect(email.vars["expiryStatusMessage"]).toContain(
      "On OneUptime 14.0.10 and earlier, single sign-on (SSO) stops then too.",
    );
  });

  test("a week before the grace period ends: still says when the features stop", async () => {
    licenseExpiring(at(-(ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS - 7)));

    await runTick();

    const email: SentEmail = reminders()[0]!;

    expect(email.vars["expiryStatus"]).toBe(
      `Expired ${ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS - 7} days ago`,
    );
    expect(email.vars["expiryStatusMessage"]).toContain(
      "when the grace period ends, SCIM provisioning and audit logging stop",
    );
  });

  test("when the grace period ends: says the features have stopped", async () => {
    licenseExpiring(at(-ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS, -1));

    await runTick();

    const message: string = reminders()[0]!.vars["expiryStatusMessage"]!;

    expect(message).toContain(
      "SCIM provisioning and audit logging have stopped and enterprise configuration is read-only",
    );
    expect(message).toContain(
      "On OneUptime 14.0.10 and earlier, single sign-on (SSO) has stopped too.",
    );
  });

  test("an abandoned license goes quiet once the grace period has ended", async () => {
    licenseExpiring(at(-(ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS + 3)));

    await runTick();

    expect(reminders()).toEqual([]);
  });

  test("a renewal - a new expiry - starts the stages over", async () => {
    const firstExpiry: Date = at(1);
    licenseExpiring(firstExpiry);

    await runTick();

    // Renewed for a year: 45 days before the new expiry, its first notice.
    const renewedTo: Date = new Date(firstExpiry.getTime() + 365 * DAY_IN_MS);
    licenseExpiring(renewedTo);

    await runTick(new Date(renewedTo.getTime() - 45 * DAY_IN_MS));

    expect(
      fakeActivities.rows
        .filter((row: StoredRow): boolean => {
          return (
            row["activityType"] === EnterpriseLicenseActivityType.ExpiryReminder
          );
        })
        .map((row: StoredRow): unknown => {
          return row["reminderStage"];
        }),
    ).toEqual(["OneDay", "FirstNotice"]);
  });

  test("a license with nobody to tell is recorded as such, and its stage is not sent later", async () => {
    licenseExpiring(at(14), {
      email: undefined,
      otherContactEmails: undefined,
    });
    mockGlobalConfigService.findOneById.mockResolvedValue({});
    mockEnterpriseLicenseInstanceService.findBy.mockResolvedValue([]);

    await runTick();

    expect(mockMailService.sendMail).not.toHaveBeenCalled();
    expect(fakeActivities.rows[0]).toMatchObject({
      activityType: EnterpriseLicenseActivityType.ExpiryReminder,
      deliveryStatus: EnterpriseLicenseEmailDelivery.NoRecipients,
    });
  });

  test("a reminder the mail service refused is recorded as failed", async () => {
    licenseExpiring(at(14));
    mockMailService.sendMail.mockResolvedValue({
      isSuccess: (): boolean => {
        return false;
      },
    });

    await runTick();

    expect(fakeActivities.rows[0]!["deliveryStatus"]).toBe(
      EnterpriseLicenseEmailDelivery.Failed,
    );
  });

  test("one license that fails does not stop the others", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        id: "00000000-0000-4000-8000-0000000000bb",
        expiresAt: at(14),
        email: "first@acme.com",
      }),
      makeLicense({ expiresAt: at(14), email: "second@acme.com" }),
    ]);
    mockEnterpriseLicenseInstanceService.findBy
      .mockRejectedValueOnce(new Error("database went away"))
      .mockResolvedValue([]);

    await runTick();

    expect(
      reminders().map((email: SentEmail): string => {
        return email.to;
      }),
    ).toEqual(["second@acme.com", "licenses@oneuptime.com"]);
  });
});

/*
 * The templates read these variables by name. A rename on either side
 * sends an email with a blank line or a button that goes nowhere, and
 * nothing else would notice.
 */
describe("the reminder and user limit emails set every variable their templates read", () => {
  test("the expiry reminder, for a contact", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({ expiresAt: at(14), email: "buyer@acme.com" }),
    ]);

    await runTick();

    const vars: Record<string, string> = reminders()[0]!.vars;
    const referenced: Array<string> = variablesOfTemplate(
      "EnterpriseLicenseExpiryReminder",
    );

    expect(referenced).toEqual([
      "companyName",
      "emailTitle",
      "expiresAt",
      "expiryStatus",
      "expiryStatusMessage",
      "licenseKey",
      "licensePageUrl",
      "recipientReason",
    ]);

    for (const name of referenced) {
      expect({ name, set: (vars[name] || "").length > 0 }).toEqual({
        name,
        set: true,
      });
    }
  });

  test("the user limit email, for a contact", async () => {
    mockEnterpriseLicenseService.findBy.mockResolvedValue([
      makeLicense({
        currentUserCount: 12,
        userLimit: 10,
        email: "buyer@acme.com",
      }),
    ]);

    await runTick();

    const vars: Record<string, string> = sentEmails(
      EmailTemplateType.EnterpriseLicenseUserLimitBreach,
    )[0]!.vars;
    const referenced: Array<string> = variablesOfTemplate(
      "EnterpriseLicenseUserLimitBreach",
    );

    expect(referenced).toEqual([
      "companyName",
      "currentUserCount",
      "instanceCount",
      "licenseKey",
      "licensePageUrl",
      "recipientReason",
      "userLimit",
      "usersOverLimit",
    ]);

    for (const name of referenced) {
      expect({ name, set: (vars[name] || "").length > 0 }).toEqual({
        name,
        set: true,
      });
    }
  });
});
