import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import User from "Common/Models/DatabaseModels/User";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import MailService from "Common/Server/Services/MailService";
import UserService from "Common/Server/Services/UserService";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import ServedCertificate from "Common/Server/Utils/InstanceHealth/ServedCertificate";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "Common/Types/InstallationHealth/ServedCertificate";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import RunCron from "../../../../FeatureSet/Workers/Utils/Cron";
import {
  evaluateServedCertificate,
  runEvaluateServedCertificateWithLock,
  SERVED_CERTIFICATE_JOB_NAME,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/EvaluateServedCertificate";
import { toServedCertificateCheckResult } from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/ServedCertificateNotification";
import { InstanceHealthCheckResult } from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthNotification";
import * as InstanceHealthLock from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock";
import { ENTERPRISE_OWNED_JOB_NAMES } from "../../../../Utils/EnterpriseLoader";

/*
 * TELLING THE MASTER ADMINS WHEN BROWSERS REFUSE THIS SERVER'S CERTIFICATE
 * (#12970, Workers' InstanceHealth:EvaluateServedCertificate).
 *
 * The certificate people get at https://HOST, whoever ends TLS: one email
 * when browsers refuse it or it expires within two weeks, nothing more
 * while it stays so, a Resolved row once it is valid. A check that could
 * not open HOST from inside the network says nothing either way.
 */

const now: Date = new Date("2026-12-04T10:00:00.000Z");
const later: Date = new Date("2026-12-04T11:00:00.000Z");

const served: (
  state: ServedCertificateState,
  overrides?: Partial<ServedCertificateFact>,
) => ServedCertificateFact = (
  state: ServedCertificateState,
  overrides: Partial<ServedCertificateFact> = {},
): ServedCertificateFact => {
  return {
    state: state,
    address: "oneuptime.example.com",
    issuer: "Acme CA",
    expiresAt: "2026-12-14T10:00:00.000Z",
    daysUntilExpiry: 10,
    checkedAt: now.toISOString(),
    ...overrides,
  };
};

describe("the certificate people get, as the state machine takes it", () => {
  test("a certificate at the operator's proxy expiring in ten days: its issuer, its date, where to renew it", () => {
    const check: InstanceHealthCheckResult | null =
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.ExpiringSoon),
        isProvisioningSsl: false,
        hostOrderError: null,
      });

    expect(check).not.toBeNull();
    expect(check!.isBreaching).toBe(true);
    expect(check!.isCritical).toBe(false);
    expect(check!.subject).toBe(
      "People who open https://oneuptime.example.com get a certificate that expires within two weeks",
    );
    expect(check!.details).toEqual([
      { title: "Address: ", text: "https://oneuptime.example.com" },
      {
        title: "Served: ",
        text: "a certificate that expires within two weeks",
      },
      { title: "Issued by: ", text: "Acme CA" },
      { title: "Expires: ", text: "2026-12-14 10:00 UTC" },
    ]);
    expect(check!.remediation).toContain("Renew it where it is issued");
    expect(check!.remediation).toContain("load balancer or cert-manager");
  });

  test("HOST's first order failed: the temporary certificate, with Let's Encrypt's reason", () => {
    const check: InstanceHealthCheckResult | null =
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.Placeholder, {
          issuer: "OneUptime",
        }),
        isProvisioningSsl: true,
        hostOrderError:
          "Let's Encrypt refused the order: CAA record for oneuptime.example.com prevents issuance.",
      });

    expect(check!.isBreaching).toBe(true);
    expect(check!.isCritical).toBe(true);
    expect(check!.subject).toBe(
      "People who open https://oneuptime.example.com get a temporary certificate: Let's Encrypt has not issued one yet",
    );
    expect(check!.details).toContainEqual({
      title: "Last order: ",
      text: "Let's Encrypt refused the order: CAA record for oneuptime.example.com prevents issuance.",
    });
  });

  test("the temporary certificate while the first order is still on its way says nothing yet", () => {
    expect(
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.Placeholder),
        isProvisioningSsl: true,
        hostOrderError: null,
      }),
    ).toBeNull();
  });

  test.each([
    [ServedCertificateState.Untrusted, "a certificate browsers do not trust"],
    [ServedCertificateState.WrongName, "a certificate for another name"],
    [ServedCertificateState.Expired, "a certificate that has expired"],
  ])("%s is critical", (state: ServedCertificateState, words: string) => {
    const check: InstanceHealthCheckResult | null =
      toServedCertificateCheckResult({
        fact: served(state),
        isProvisioningSsl: false,
        hostOrderError: null,
      });

    expect(check!.isBreaching).toBe(true);
    expect(check!.isCritical).toBe(true);
    expect(check!.subject).toContain(words);
  });

  test("HOST could not be opened from inside the network: nothing is known, nothing is said", () => {
    expect(
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.Unreachable, {
          reason: "ETIMEDOUT",
        }),
        isProvisioningSsl: false,
        hostOrderError: null,
      }),
    ).toBeNull();
  });

  test("a valid certificate clears", () => {
    expect(
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.Ok, { daysUntilExpiry: 60 }),
        isProvisioningSsl: false,
        hostOrderError: null,
      })!.isBreaching,
    ).toBe(false);
  });

  // Your own certificate for HOST (SSL_CERTIFICATE_FILE, #12971).
  test("with your own certificate, the temporary one says yours cannot be served, at once, and where to read why", () => {
    const check: InstanceHealthCheckResult | null =
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.Placeholder, {
          issuer: "OneUptime",
          isOwnCertificate: true,
        }),
        isProvisioningSsl: false,
        hostOrderError: null,
      });

    expect(check!.isCritical).toBe(true);
    expect(check!.subject).toBe(
      "People who open https://oneuptime.example.com get a temporary certificate: the ingress cannot serve your own certificate",
    );
    expect(check!.remediation).toContain("The ingress's log says why");
  });

  test("with your own certificate, one that expires soon is renewed where its files or Secret are", () => {
    const check: InstanceHealthCheckResult | null =
      toServedCertificateCheckResult({
        fact: served(ServedCertificateState.ExpiringSoon, {
          isOwnCertificate: true,
        }),
        isProvisioningSsl: false,
        hostOrderError: null,
      });

    expect(check!.subject).toBe(
      "People who open https://oneuptime.example.com get a certificate that expires within two weeks",
    );
    expect(check!.remediation).toBe(
      "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.",
    );
  });
});

describe("InstanceHealth:EvaluateServedCertificate", () => {
  let createSpy: jest.SpyInstance;
  let mailSpy: jest.SpyInstance;
  let checkSpy: jest.SpyInstance;

  const useLatestLog: (status?: InstanceHealthLogStatus) => void = (
    status?: InstanceHealthLogStatus,
  ): void => {
    jest
      .spyOn(InstanceHealthLogService, "findOneBy")
      .mockImplementation((async (): Promise<InstanceHealthLog | null> => {
        if (!status) {
          return null;
        }

        const log: InstanceHealthLog = new InstanceHealthLog();
        log.id = new ObjectID("log-served-certificate");
        log.eventType =
          InstanceHealthLogEventType.ServedCertificateNotification;
        log.status = status;
        return log;
      }) as never);
  };

  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);
    jest.spyOn(OneUptimeDate, "getSomeMinutesAfter").mockReturnValue(later);
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    createSpy = jest
      .spyOn(InstanceHealthLogService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<InstanceHealthLog>,
        ): Promise<InstanceHealthLog> => {
          createBy.data.id = new ObjectID("created-log");
          return createBy.data;
        },
      );
    jest
      .spyOn(InstanceHealthLogService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const admin: User = new User();
    admin.id = new ObjectID("admin-1");
    admin.email = new Email("admin@example.com");

    jest.spyOn(UserService, "findBy").mockResolvedValue([admin] as never);
    mailSpy = jest.spyOn(MailService, "sendMail").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
    } as never);
    checkSpy = jest.spyOn(ServedCertificate, "check");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a certificate expiring in ten days is told to the master admins once", async () => {
    checkSpy.mockResolvedValue(served(ServedCertificateState.ExpiringSoon));
    useLatestLog();

    await evaluateServedCertificate();

    expect(mailSpy).toHaveBeenCalledTimes(1);

    const mail: {
      toEmail: Email;
      templateType: EmailTemplateType;
      subject: string;
      vars: Record<string, string>;
    } = mailSpy.mock.calls[0][0];

    expect(mail.templateType).toBe(EmailTemplateType.ServedCertificateWarning);
    expect(mail.toEmail.toString()).toBe("admin@example.com");
    expect(mail.subject).toContain("https://oneuptime.example.com");
    expect(mail.vars["detail3Text"]).toBe("Acme CA");
    expect(mail.vars["detail4Text"]).toBe("2026-12-14 10:00 UTC");
    expect(mail.vars["healthPageButtonText"]).toBe("View OneUptime Health");

    // The next check finds it told, and says nothing more.
    mailSpy.mockClear();
    createSpy.mockClear();
    useLatestLog(InstanceHealthLogStatus.NotificationActive);

    await evaluateServedCertificate();

    expect(mailSpy).not.toHaveBeenCalled();
    expect(createSpy).not.toHaveBeenCalled();
  });

  test("a check that could not open HOST holds what was told", async () => {
    checkSpy.mockResolvedValue(
      served(ServedCertificateState.Unreachable, { reason: "ETIMEDOUT" }),
    );
    useLatestLog(InstanceHealthLogStatus.NotificationActive);

    await evaluateServedCertificate();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("a renewed certificate resolves it", async () => {
    checkSpy.mockResolvedValue(
      served(ServedCertificateState.Ok, { daysUntilExpiry: 80 }),
    );
    useLatestLog(InstanceHealthLogStatus.NotificationActive);

    await evaluateServedCertificate();

    expect(mailSpy).not.toHaveBeenCalled();
    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(createSpy.mock.calls[0][0].data.status).toBe(
      InstanceHealthLogStatus.Resolved,
    );
  });

  test("over plain HTTP there is nothing to check, and nothing is told", async () => {
    checkSpy.mockResolvedValue(null);
    useLatestLog();

    await evaluateServedCertificate();

    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });
});

describe("the job's schedule", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("runs every fifteen minutes, under the instance-health lease", async () => {
    expect(RunCron).toHaveBeenCalledWith(
      SERVED_CERTIFICATE_JOB_NAME,
      {
        schedule: EVERY_FIFTEEN_MINUTE,
        runOnStartup: false,
        timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
          InstanceHealthLock.INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
        ),
      },
      expect.any(Function),
    );

    const leaseSpy: jest.SpyInstance = jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockResolvedValue(undefined as never);

    await runEvaluateServedCertificateWithLock();

    expect(leaseSpy).toHaveBeenCalledWith({
      jobName: SERVED_CERTIFICATE_JOB_NAME,
      lockLabel: "oneuptime:instance-health:served-certificate",
      leaseTtlInSeconds:
        InstanceHealthLock.INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
      run: evaluateServedCertificate,
    });
  });

  test("is a core job on every edition, started with the workers", () => {
    expect(ENTERPRISE_OWNED_JOB_NAMES).not.toContain(
      SERVED_CERTIFICATE_JOB_NAME,
    );
    expect(
      fs.readFileSync(
        nodePath.join(__dirname, "../../../../FeatureSet/Workers/Index.ts"),
        "utf8",
      ),
    ).toContain('import "./Jobs/InstanceHealth/EvaluateServedCertificate";');
  });
});
