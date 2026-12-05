/**
 * Admin Health's TLS finding (#12969): the order's own reason on it, HOST's
 * fix by that reason and naming the CoreSSL lines rather than the Nginx
 * logs, and the custom domains of projects grouped by whose move it is -
 * one finding worth a look for those only their projects can fix, linking
 * each project, and one to fix for a cause on the server's side.
 */

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthTlsCertificateIssue,
  TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { CertificateOrderFailureCause } from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import { describe, expect, test } from "@jest/globals";

const HOST: string = "oneuptime.example.com";

const CNAME_GONE: string =
  "We could not renew the certificate of status.acme.com because its CNAME record could not be verified. The certificate keeps serving until it expires; please check that the record still points to OneUptime.";

function findingsOf(
  issues: Array<InstallationHealthTlsCertificateIssue>,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.tlsCertificateFindings({
    tlsCertificateIssues: issues,
  } as unknown as InstallationHealthFacts);
}

function customDomain(
  index: number,
  cause: CertificateOrderFailureCause,
  error: string,
): InstallationHealthTlsCertificateIssue {
  return {
    domain: `status${index}.acme.com`,
    status: "expiring_soon",
    daysUntilExpiry: 10,
    recentOrderFailures: TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
    lastOrderError: error,
    isPrimaryHost: false,
    lastOrderCause: cause,
    projectIds: [`project-${index}`],
  };
}

describe("Admin Health's TLS finding", () => {
  test("HOST's failing renewal shows Let's Encrypt's reason, and a fix by it that names CoreSSL", () => {
    const reason: string =
      'Let\'s Encrypt refused the certificate for oneuptime.example.com: CAA record for example.com prevents issuance. Add letsencrypt.org to that CAA record (0 issue "letsencrypt.org"), or remove the record.';

    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        domain: HOST,
        status: "healthy",
        daysUntilExpiry: 25,
        recentOrderFailures: TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
        lastOrderError: reason,
        isPrimaryHost: true,
        lastOrderCause: CertificateOrderFailureCause.Caa,
      },
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      `${InstallationHealthFindingId.TlsCertificateExpiry}-${HOST}`,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
    );
    expect(findings[0]!.sentence).toContain("CAA record for example.com");
    expect(findings[0]!.fix).toBe(
      INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE[CertificateOrderFailureCause.Caa],
    );
    expect(findings[0]!.fixSentence).toContain("CoreSSL");
    expect(findings[0]!.fixSentence).not.toContain("Nginx");
  });

  test("the fix of a certificate whose cause is unknown names CoreSSL, not Nginx", () => {
    const fix: string =
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.TlsCertificateExpiry
      ].fix;

    expect(fix).toContain("CoreSSL");
    expect(fix).not.toContain("Nginx");
  });

  test("ten custom domains whose CNAME records were removed are one finding worth a look, linking their projects", () => {
    const issues: Array<InstallationHealthTlsCertificateIssue> = [];

    for (let index: number = 0; index < 10; index++) {
      issues.push(
        customDomain(
          index,
          CertificateOrderFailureCause.CnameRemoved,
          CNAME_GONE,
        ),
      );
    }

    const findings: Array<InstallationHealthFinding> = findingsOf(issues);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.TlsCustomDomainCertificates,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.sentence).toContain(
      "Certificates of 10 custom domains",
    );
    expect(findings[0]!.sentence).toContain(
      "status0.acme.com, status1.acme.com",
    );
    expect(findings[0]!.adminPath).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.projects,
    );
    expect(findings[0]!.links).toHaveLength(10);
    expect(findings[0]!.links![3]).toEqual({
      text: "status3.acme.com",
      adminPath: "/admin/projects/project-3",
    });
  });

  test("port 80 unreachable for every domain is still something to fix, for HOST and for the custom domains", () => {
    const timeout: (domain: string) => string = (domain: string): string => {
      return `Let's Encrypt refused the certificate for ${domain}: 203.0.113.7: Fetching http://${domain}/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem).`;
    };

    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        domain: HOST,
        status: "expiring_soon",
        daysUntilExpiry: 9,
        recentOrderFailures: TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
        lastOrderError: timeout(HOST),
        isPrimaryHost: true,
        lastOrderCause: CertificateOrderFailureCause.Connection,
      },
      customDomain(
        1,
        CertificateOrderFailureCause.Connection,
        timeout("status1.acme.com"),
      ),
      customDomain(
        2,
        CertificateOrderFailureCause.Connection,
        timeout("status2.acme.com"),
      ),
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      [
        `${InstallationHealthFindingId.TlsCertificateExpiry}-${HOST}`,
        InstallationHealthLevel.Fix,
      ],
      [
        InstallationHealthFindingId.TlsCustomDomainCertificatesServer,
        InstallationHealthLevel.Fix,
      ],
    ]);
    expect(findings[1]!.sentence).toContain(
      "Certificates of 2 custom domains are failing to renew for a cause on this server's side",
    );
    expect(findings[1]!.sentence).toContain("Timeout during connect");
  });

  test("one custom domain that Let's Encrypt cannot reach is its own DNS: worth a look, not a fix", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      customDomain(
        1,
        CertificateOrderFailureCause.Connection,
        "Let's Encrypt refused the certificate for status1.acme.com: Timeout during connect.",
      ),
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.TlsCustomDomainCertificates]);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
  });

  test("Let's Encrypt out of reach for one custom domain is the server's", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      customDomain(
        1,
        CertificateOrderFailureCause.LetsEncryptUnreachable,
        "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) directly, without a proxy: the name does not resolve (ENOTFOUND).",
      ),
    ]);

    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.TlsCustomDomainCertificatesServer,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
  });

  test("a custom domain without a recorded cause keeps a finding of its own, with its reason and its project", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        domain: "status.acme.com",
        status: "expiring_soon",
        daysUntilExpiry: 5,
        recentOrderFailures: 1,
        lastOrderError: "Unable to order certificate for status.acme.com.",
        isPrimaryHost: false,
        projectIds: ["project-1"],
      },
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      `${InstallationHealthFindingId.TlsCertificateExpiry}-status.acme.com`,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
    );
    expect(findings[0]!.sentence).toContain("5 days");
    expect(findings[0]!.links).toEqual([
      { text: "status.acme.com", adminPath: "/admin/projects/project-1" },
    ]);
  });

  test("a custom domain failing for a cause OneUptime could not read keeps a finding of its own, to fix", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      customDomain(
        1,
        CertificateOrderFailureCause.Other,
        "Unable to order certificate for status1.acme.com: socket hang up.",
      ),
      customDomain(
        2,
        CertificateOrderFailureCause.Caa,
        "CAA record for acme.com prevents issuance",
      ),
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      [
        `${InstallationHealthFindingId.TlsCertificateExpiry}-status1.acme.com`,
        InstallationHealthLevel.Fix,
      ],
      [
        InstallationHealthFindingId.TlsCustomDomainCertificates,
        InstallationHealthLevel.Warn,
      ],
    ]);
  });

  test("the links come back through the answer the Admin Dashboard reads", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      customDomain(
        1,
        CertificateOrderFailureCause.Caa,
        "CAA record for acme.com prevents issuance",
      ),
    ]);

    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(
        JSON.parse(
          JSON.stringify({
            findings: findings,
            checked: [],
            version: {},
            checkedAt: "2026-12-04T10:00:00.000Z",
          }),
        ),
      );

    expect(answer?.findings[0]!.links).toEqual([
      { text: "status1.acme.com", adminPath: "/admin/projects/project-1" },
    ]);
  });
});
