/**
 * Admin Health's TLS finding (#12969): the order's own reason on it, and
 * HOST's fix by that reason, naming the CoreSSL lines rather than the Nginx
 * logs. It is HOST's certificate alone (#13012): a project's custom domain
 * is never a finding, whatever its cause, for its project's Setup health
 * says what is wrong with it.
 */

import InstallationHealthUtil, {
  INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
  INSTALLATION_HEALTH_WORDS,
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

// Let's Encrypt's answer when port 80 of `domain` cannot be reached.
const timeout: (domain: string) => string = (domain: string): string => {
  return `Let's Encrypt refused the certificate for ${domain}: 203.0.113.7: Fetching http://${domain}/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem).`;
};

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

  test("a project's custom domain is never a finding, whatever its cause or state (#13012)", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      customDomain(1, CertificateOrderFailureCause.CnameRemoved, CNAME_GONE),
      customDomain(
        2,
        CertificateOrderFailureCause.Caa,
        "CAA record for acme.com prevents issuance",
      ),
      customDomain(
        3,
        CertificateOrderFailureCause.Connection,
        timeout("status3.acme.com"),
      ),
      customDomain(
        4,
        CertificateOrderFailureCause.LetsEncryptUnreachable,
        "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) directly, without a proxy: the name does not resolve (ENOTFOUND).",
      ),
      customDomain(
        5,
        CertificateOrderFailureCause.Other,
        "Unable to order certificate for status5.acme.com: socket hang up.",
      ),
      {
        domain: "status6.acme.com",
        status: "expired",
        daysUntilExpiry: 0,
        recentOrderFailures: 1,
        lastOrderError: "Unable to order certificate for status6.acme.com.",
        isPrimaryHost: false,
      },
    ]);

    expect(findings).toEqual([]);
  });

  test("port 80 unreachable for every domain is HOST's finding alone, with HOST's fix and no page of a project", () => {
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
    ]);
    expect(findings[0]!.sentence).toContain("Timeout during connect");
    expect(findings[0]!.sentence).not.toContain("status1.acme.com");
    expect(findings[0]!.fix).toBe(
      INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE[
        CertificateOrderFailureCause.Connection
      ],
    );
    expect(findings[0]!.adminPath).toBeNull();
    expect(findings[0]!.links).toBeUndefined();
  });

  test("a certificate that does not say whose it is, as a reader from before #12969 sends it, is HOST's", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      {
        domain: HOST,
        status: "expired",
        daysUntilExpiry: 0,
        recentOrderFailures: 0,
      },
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
    ]);
  });
});
