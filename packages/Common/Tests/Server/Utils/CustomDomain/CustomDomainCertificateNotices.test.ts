import CustomDomainCertificateNotices, {
  CustomDomainCertificateNoticeRow,
  CustomDomainCertificateNoticeRunResult,
} from "../../../../Server/Utils/CustomDomain/CustomDomainCertificateNotices";
import { CustomDomainPageKind } from "../../../../Server/Utils/CustomDomain/CustomDomainPages";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "../../../../Server/Utils/Greenlock/CertificateOrderFailures";
import CertificateOwners from "../../../../Server/Utils/Greenlock/CertificateOwners";
import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import ProjectService from "../../../../Server/Services/ProjectService";
import StatusPageDomainService from "../../../../Server/Services/StatusPageDomainService";
import AcmeCertificate from "../../../../Models/DatabaseModels/AcmeCertificate";
import Project from "../../../../Models/DatabaseModels/Project";
import { CertificateOrderFailureCause } from "../../../../Types/CustomDomain/CertificateOrderFailureCause";
import {
  CustomDomainCertificateNotice,
  CustomDomainCertificateNoticeState,
} from "../../../../Types/CustomDomain/CustomDomainCertificateNotice";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthTlsCertificateIssue,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * The daily run that tells a project's owners of its custom domains'
 * certificates (#12983): one email per project, naming each domain, the
 * page it serves, why, the date it stops working and its Custom Domains
 * page - once, not again the next day; an uploaded certificate at 30 and at
 * 7 days; nothing for a cause on the server's side, which Admin Health
 * tells the admins of.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const HOUR_IN_MS: number = 60 * 60 * 1000;
const NOW: Date = new Date("2026-12-04T08:00:00.000Z");

const ACME: string = "6c3a1f7e-0b1d-4d55-8a46-0000000000a1";
const GLOBEX: string = "6c3a1f7e-0b1d-4d55-8a46-0000000000b2";
const PRIMARY_HOST: string = "oneuptime.example.com";

function at(offsetInMs: number): Date {
  return new Date(NOW.getTime() + offsetInMs);
}

function row(
  overrides: Partial<CustomDomainCertificateNoticeRow> &
    Pick<CustomDomainCertificateNoticeRow, "id" | "domain">,
): CustomDomainCertificateNoticeRow {
  return {
    kind: CustomDomainPageKind.StatusPage,
    projectId: ACME,
    pageId: "6c3a1f7e-0b1d-4d55-8a46-0000000000c3",
    pageName: "Acme Status",
    isCustomCertificate: false,
    uploadedCertificateExpiresAt: null,
    notice: null,
    ...overrides,
  };
}

function failure(data: {
  cause: CertificateOrderFailureCause;
  error: string;
  failingForInHours: number;
  now?: Date | undefined;
}): CertificateOrderFailure {
  const now: Date = data.now || NOW;

  return {
    error: data.error,
    cause: data.cause,
    failedAt: new Date(now.getTime() - HOUR_IN_MS),
    firstFailedAt: new Date(
      now.getTime() - data.failingForInHours * HOUR_IN_MS,
    ),
    failures: 6,
  } as CertificateOrderFailure;
}

function certificates(
  byDomain: Record<string, Date>,
): Map<string, AcmeCertificate> {
  const map: Map<string, AcmeCertificate> = new Map<string, AcmeCertificate>();

  for (const [domain, expiresAt] of Object.entries(byDomain)) {
    const certificate: AcmeCertificate = new AcmeCertificate();
    certificate.domain = domain;
    certificate.expiresAt = expiresAt;
    map.set(domain, certificate);
  }

  return map;
}

interface Installation {
  rows: Array<CustomDomainCertificateNoticeRow>;
  certificates: Map<string, AcmeCertificate>;
  failures: Map<string, CertificateOrderFailure>;
}

interface Email {
  projectId: string;
  subject: string;
  html: string;
}

/*
 * One daily run over the installation, as the server holds it: the rows
 * keep what the run writes, for the next run.
 */
async function runOn(data: {
  installation: Installation;
  now: Date;
  mayTell?: boolean | undefined;
  deadline?: JobDeadline | undefined;
  // Called after each notice the run keeps.
  afterWrite?: (() => void) | undefined;
  // Leave the spies for the test to read; afterEach restores them.
  keepSpies?: boolean | undefined;
}): Promise<{
  result: CustomDomainCertificateNoticeRunResult;
  emails: Array<Email>;
}> {
  const emails: Array<Email> = [];

  jest.spyOn(CustomDomainCertificateNotices, "readRows").mockResolvedValue(
    data.installation.rows.map((each: CustomDomainCertificateNoticeRow) => {
      return { ...each };
    }),
  );
  jest
    .spyOn(GreenlockUtil, "findCertificatesByDomain")
    .mockResolvedValue(data.installation.certificates);
  jest
    .spyOn(CertificateOrderFailures, "get")
    .mockResolvedValue(data.installation.failures);
  jest
    .spyOn(CertificateOwners, "getPrimaryHostname")
    .mockReturnValue(PRIMARY_HOST);
  jest
    .spyOn(CustomDomainCertificateNotices, "writeNotice")
    .mockImplementation(
      async (
        written: CustomDomainCertificateNoticeRow,
        notice: CustomDomainCertificateNotice | null,
      ): Promise<void> => {
        const kept: CustomDomainCertificateNoticeRow | undefined =
          data.installation.rows.find(
            (each: CustomDomainCertificateNoticeRow): boolean => {
              return each.id === written.id;
            },
          );

        kept!.notice = notice;
        data.afterWrite?.();
      },
    );
  jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation(async (): Promise<Project> => {
      const project: Project = new Project();
      project.name = "Acme";
      return project;
    });
  jest
    .spyOn(ProjectService, "sendEmailToProjectOwners")
    .mockImplementation(
      async (projectId: ObjectID, subject: string, html: string) => {
        emails.push({
          projectId: projectId.toString(),
          subject: subject,
          html: html,
        });
      },
    );

  const result: CustomDomainCertificateNoticeRunResult =
    await CustomDomainCertificateNotices.run({
      now: data.now,
      mayTell: data.mayTell ?? true,
      deadline: data.deadline,
    });

  if (!data.keepSpies) {
    jest.restoreAllMocks();
  }

  return { result: result, emails: emails };
}

afterEach(() => {
  jest.restoreAllMocks();
});

const CNAME_GONE: string =
  "We could not renew the certificate of status.acme.com because its CNAME record could not be verified. The certificate keeps serving until it expires; please check that the record still points to OneUptime.";

describe("a status page domain whose CNAME record was removed, with 20 days left", () => {
  test("one email to the project's owners names the domain, the reason and the date it stops working; none the next day", async () => {
    const installation: Installation = {
      rows: [row({ id: "d1", domain: "status.acme.com" })],
      certificates: certificates({ "status.acme.com": at(20 * DAY_IN_MS) }),
      failures: new Map<string, CertificateOrderFailure>([
        [
          "status.acme.com",
          failure({
            cause: CertificateOrderFailureCause.CnameRemoved,
            error: CNAME_GONE,
            failingForInHours: 30,
          }),
        ],
      ]),
    };

    const today: { emails: Array<Email> } = await runOn({
      installation: installation,
      now: NOW,
    });

    expect(today.emails).toHaveLength(1);
    expect(today.emails[0]!.projectId).toBe(ACME);
    expect(today.emails[0]!.subject).toBe(
      "status.acme.com stops opening over HTTPS on 2026-12-24 08:00 UTC",
    );
    expect(today.emails[0]!.html).toContain("<b>status.acme.com</b>");
    expect(today.emails[0]!.html).toContain("(status page Acme Status)");
    // SafeHtml escapes the apostrophe-free reason as it is.
    expect(today.emails[0]!.html).toContain(
      "because its CNAME record could not be verified",
    );
    expect(today.emails[0]!.html).toContain(
      "It stops opening over HTTPS on 2026-12-24 08:00 UTC.",
    );
    expect(today.emails[0]!.html).toContain(
      `/dashboard/${ACME}/status-pages/6c3a1f7e-0b1d-4d55-8a46-0000000000c3/domains`,
    );
    expect(installation.rows[0]!.notice).toMatchObject({
      state: CustomDomainCertificateNoticeState.CnameRemoved,
      toldAt: NOW.toISOString(),
    });

    const tomorrow: Date = at(DAY_IN_MS);
    installation.failures.set(
      "status.acme.com",
      failure({
        cause: CertificateOrderFailureCause.CnameRemoved,
        error: CNAME_GONE,
        failingForInHours: 54,
        now: tomorrow,
      }),
    );

    const nextDay: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({ installation: installation, now: tomorrow });

    expect(nextDay.emails).toEqual([]);
    expect(nextDay.result).toEqual({ written: 0, told: 0, emailedProjects: 0 });
  });

  test("two domains of one project are one email; another project's is its own", async () => {
    const installation: Installation = {
      rows: [
        row({ id: "d1", domain: "status.acme.com" }),
        row({
          id: "d2",
          domain: "dash.acme.com",
          kind: CustomDomainPageKind.Dashboard,
          pageName: "Ops",
        }),
        row({ id: "d3", domain: "status.globex.com", projectId: GLOBEX }),
      ],
      certificates: certificates({
        "status.acme.com": at(20 * DAY_IN_MS),
        "dash.acme.com": at(15 * DAY_IN_MS),
        "status.globex.com": at(12 * DAY_IN_MS),
      }),
      failures: new Map<string, CertificateOrderFailure>(
        ["status.acme.com", "dash.acme.com", "status.globex.com"].map(
          (domain: string): [string, CertificateOrderFailure] => {
            return [
              domain,
              failure({
                cause: CertificateOrderFailureCause.CnameRemoved,
                error: `We could not renew the certificate of ${domain} because its CNAME record could not be verified.`,
                failingForInHours: 30,
              }),
            ];
          },
        ),
      ),
    };

    const run: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({ installation: installation, now: NOW });

    expect(
      run.emails.map((email: Email): string => {
        return email.projectId;
      }),
    ).toEqual([ACME, GLOBEX]);
    expect(run.emails[0]!.subject).toBe(
      "2 custom domains of Acme stop opening over HTTPS soon",
    );
    // Soonest to stop working first.
    expect(run.emails[0]!.html.indexOf("dash.acme.com")).toBeLessThan(
      run.emails[0]!.html.indexOf("status.acme.com"),
    );
    expect(run.emails[0]!.html).toContain("(dashboard Ops)");
    expect(run.emails[0]!.html).toContain(
      `/dashboard/${ACME}/dashboards/6c3a1f7e-0b1d-4d55-8a46-0000000000c3/custom-domains`,
    );
    expect(run.result).toEqual({ written: 3, told: 3, emailedProjects: 2 });
  });
});

describe("the run's deadline (#12154)", () => {
  function twoProjects(): Installation {
    return {
      rows: [
        row({ id: "d1", domain: "status.acme.com" }),
        row({ id: "d2", domain: "status.globex.com", projectId: GLOBEX }),
      ],
      certificates: certificates({
        "status.acme.com": at(20 * DAY_IN_MS),
        "status.globex.com": at(12 * DAY_IN_MS),
      }),
      failures: new Map<string, CertificateOrderFailure>(
        ["status.acme.com", "status.globex.com"].map(
          (domain: string): [string, CertificateOrderFailure] => {
            return [
              domain,
              failure({
                cause: CertificateOrderFailureCause.CnameRemoved,
                error: `We could not renew the certificate of ${domain} because its CNAME record could not be verified.`,
                failingForInHours: 30,
              }),
            ];
          },
        ),
      ),
    };
  }

  test("past it, no other domain is started, and the domain whose notice was kept is still told", async () => {
    const installation: Installation = twoProjects();
    const deadline: JobDeadline = new JobDeadline();

    const run: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({
      installation: installation,
      now: NOW,
      deadline: deadline,
      afterWrite: (): void => {
        deadline.end();
      },
    });

    expect(
      run.emails.map((email: Email): string => {
        return email.projectId;
      }),
    ).toEqual([ACME]);
    expect(run.result).toEqual({ written: 1, told: 1, emailedProjects: 1 });
    expect(installation.rows[1]!.notice).toBeNull();

    // The next run tells of the domain it did not start.
    const next: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({ installation: installation, now: at(HOUR_IN_MS) });

    expect(
      next.emails.map((email: Email): string => {
        return email.projectId;
      }),
    ).toEqual([GLOBEX]);
  });

  test("a run that starts past it starts nothing", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    const run: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({
      installation: twoProjects(),
      now: NOW,
      deadline: deadline,
    });

    expect(run.emails).toEqual([]);
    expect(run.result).toEqual({ written: 0, told: 0, emailedProjects: 0 });
  });
});

describe("an uploaded certificate", () => {
  test("one email 30 days before it expires and one 7 days before", async () => {
    const expiresAt: Date = at(40 * DAY_IN_MS);
    const installation: Installation = {
      rows: [
        row({
          id: "d1",
          domain: "forms.acme.com",
          kind: CustomDomainPageKind.Form,
          pageName: "Feedback",
          isCustomCertificate: true,
          uploadedCertificateExpiresAt: expiresAt,
        }),
      ],
      certificates: certificates({}),
      failures: new Map<string, CertificateOrderFailure>(),
    };

    const toldAtDaysLeft: Array<number> = [];

    for (let day: number = 0; day <= 41; day++) {
      const run: { emails: Array<Email> } = await runOn({
        installation: installation,
        now: at(day * DAY_IN_MS),
      });

      if (run.emails.length > 0) {
        expect(run.emails).toHaveLength(1);
        expect(run.emails[0]!.html).toContain("(form Feedback)");
        toldAtDaysLeft.push(40 - day);
      }
    }

    expect(toldAtDaysLeft).toEqual([30, 7]);
  });
});

describe("port 80 unreachable for every domain", () => {
  test("no project gets an email, and Admin Health raises its finding to fix", async () => {
    const timeout: (domain: string) => string = (domain: string): string => {
      return `Let's Encrypt refused the certificate for ${domain}: 203.0.113.7: Fetching http://${domain}/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem).`;
    };

    const domains: Array<string> = ["status.acme.com", "status.globex.com"];

    const installation: Installation = {
      rows: [
        row({ id: "d1", domain: "status.acme.com" }),
        row({ id: "d2", domain: "status.globex.com", projectId: GLOBEX }),
      ],
      certificates: certificates({
        "status.acme.com": at(10 * DAY_IN_MS),
        "status.globex.com": at(12 * DAY_IN_MS),
      }),
      failures: new Map<string, CertificateOrderFailure>(
        domains.map((domain: string): [string, CertificateOrderFailure] => {
          return [
            domain,
            failure({
              cause: CertificateOrderFailureCause.Connection,
              error: timeout(domain),
              failingForInHours: 72,
            }),
          ];
        }),
      ),
    };

    const run: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({ installation: installation, now: NOW });

    expect(run.emails).toEqual([]);
    expect(run.result).toEqual({ written: 0, told: 0, emailedProjects: 0 });

    // Admin Health, reading the same certificates, tells the admins.
    const issues: Array<InstallationHealthTlsCertificateIssue> = domains.map(
      (
        domain: string,
        index: number,
      ): InstallationHealthTlsCertificateIssue => {
        return {
          domain: domain,
          status: "expiring_soon",
          daysUntilExpiry: index === 0 ? 10 : 12,
          recentOrderFailures: 6,
          lastOrderError: timeout(domain),
          isPrimaryHost: false,
          lastOrderCause: CertificateOrderFailureCause.Connection,
          projectIds: [index === 0 ? ACME : GLOBEX],
        };
      },
    );

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.tlsCertificateFindings({
        tlsCertificateIssues: issues,
      } as unknown as InstallationHealthFacts);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      [
        InstallationHealthFindingId.TlsCustomDomainCertificatesServer,
        InstallationHealthLevel.Fix,
      ],
    ]);
  });

  test("HOST failing the same way makes one custom domain's failure the server's too", async () => {
    const installation: Installation = {
      rows: [row({ id: "d1", domain: "status.acme.com" })],
      certificates: certificates({ "status.acme.com": at(10 * DAY_IN_MS) }),
      failures: new Map<string, CertificateOrderFailure>(
        ["status.acme.com", PRIMARY_HOST].map(
          (domain: string): [string, CertificateOrderFailure] => {
            return [
              domain,
              failure({
                cause: CertificateOrderFailureCause.Connection,
                error: `Let's Encrypt could not connect to ${domain} on port 80.`,
                failingForInHours: 72,
              }),
            ];
          },
        ),
      ),
    };

    const run: { emails: Array<Email> } = await runOn({
      installation: installation,
      now: NOW,
    });

    expect(run.emails).toEqual([]);
  });
});

describe("what the run leaves alone", () => {
  test("no domain is marked unverified, and no failure record or its backoff is touched", async () => {
    const updateOneBy: SpyInstance<typeof StatusPageDomainService.updateOneBy> =
      jest.spyOn(StatusPageDomainService, "updateOneBy");
    const updateOneById: SpyInstance<
      typeof StatusPageDomainService.updateOneById
    > = jest.spyOn(StatusPageDomainService, "updateOneById");
    const record: SpyInstance<typeof CertificateOrderFailures.record> =
      jest.spyOn(CertificateOrderFailures, "record");
    const clear: SpyInstance<typeof CertificateOrderFailures.clear> =
      jest.spyOn(CertificateOrderFailures, "clear");

    const installation: Installation = {
      rows: [row({ id: "d1", domain: "status.acme.com" })],
      certificates: certificates({ "status.acme.com": at(20 * DAY_IN_MS) }),
      failures: new Map<string, CertificateOrderFailure>([
        [
          "status.acme.com",
          failure({
            cause: CertificateOrderFailureCause.CnameRemoved,
            error: CNAME_GONE,
            failingForInHours: 30,
          }),
        ],
      ]),
    };

    const run: { emails: Array<Email> } = await runOn({
      installation: installation,
      now: NOW,
      keepSpies: true,
    });

    expect(run.emails).toHaveLength(1);
    expect(updateOneBy).not.toHaveBeenCalled();
    expect(updateOneById).not.toHaveBeenCalled();
    expect(record).not.toHaveBeenCalled();
    expect(clear).not.toHaveBeenCalled();
  });
});

describe("with CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false", () => {
  test("nobody is emailed, and the row keeps the notice for Setup health", async () => {
    const installation: Installation = {
      rows: [row({ id: "d1", domain: "status.acme.com" })],
      certificates: certificates({ "status.acme.com": at(20 * DAY_IN_MS) }),
      failures: new Map<string, CertificateOrderFailure>([
        [
          "status.acme.com",
          failure({
            cause: CertificateOrderFailureCause.CnameRemoved,
            error: CNAME_GONE,
            failingForInHours: 30,
          }),
        ],
      ]),
    };

    const run: {
      result: CustomDomainCertificateNoticeRunResult;
      emails: Array<Email>;
    } = await runOn({ installation: installation, now: NOW, mayTell: false });

    expect(run.emails).toEqual([]);
    expect(installation.rows[0]!.notice).toMatchObject({
      state: CustomDomainCertificateNoticeState.CnameRemoved,
      toldAt: null,
    });
  });
});
