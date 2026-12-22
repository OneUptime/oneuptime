import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthOpenPeriod,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import ColumnLength from "../../../Types/Database/ColumnLength";

/*
 * A FINDING'S ID, READ WHOLE (#13110).
 *
 * Some finding ids carry a name the install chose: a certificate's domain
 * (tls-certificate-expiry-<domain>), a host the server's settings name
 * (network-unreachable-email-<host>-<port>). The Admin Dashboard reads every
 * answer with InstallationHealthUtil.parseAnswer, which cut each id to 100
 * characters, while the record of what needed attention keeps 500. So a
 * long domain's finding never found its open period - the page read as if
 * it had just appeared, every time - and two long domains that differ only
 * near their end shared one id.
 */

const CHECKED_AT: string = "2026-12-07T10:00:00.000Z";

// A domain of `length` characters, as DNS allows it: labels of at most 63.
function domainOf(length: number, last: string): string {
  const labels: Array<string> = [];
  let left: number = length - last.length - 1;

  while (left > 0) {
    const label: number = Math.min(63, left);
    labels.push("a".repeat(label));
    left -= label + 1;
  }

  const domain: string = `${labels.join(".")}.${last}`;

  return domain.slice(domain.length - length);
}

function factsWithCertificates(
  domains: Array<string>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    tlsCertificateIssues: domains.map((domain: string) => {
      return {
        domain: domain,
        status: "expired",
        daysUntilExpiry: -2,
        recentOrderFailures: 0,
      };
    }),
  };
}

// The answer as the Admin Dashboard reads it: sent as JSON, read back.
function readBack(facts: InstallationHealthFacts): InstallationHealthAnswer {
  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: CHECKED_AT,
  });

  return InstallationHealthUtil.parseAnswer(
    JSON.parse(JSON.stringify(answer)),
  )!;
}

function idsOf(answer: InstallationHealthAnswer): Array<string> {
  return answer.findings.map((finding: InstallationHealthFinding): string => {
    return finding.id;
  });
}

function periodOf(
  finding: InstallationHealthFinding,
): InstallationHealthHistoryPeriod {
  return {
    findingKey: finding.id,
    kind: InstallationHealthFindingId.TlsCertificateExpiry,
    level: InstallationHealthLevel.Fix,
    lastLevel: InstallationHealthLevel.Fix,
    openedAt: "2026-12-05T08:00:00.000Z",
    lastSeenAt: CHECKED_AT,
    clearedAt: null,
    closedAt: null,
    checkCount: 600,
    finding: finding,
    worstFinding: finding,
  };
}

function historyOf(
  periods: Array<InstallationHealthHistoryPeriod>,
): InstallationHealthHistoryAnswer {
  return {
    from: "2026-11-08T00:00:00.000Z",
    to: CHECKED_AT,
    timezone: "UTC",
    firstCheckAt: "2026-11-08T00:05:00.000Z",
    lastCheckAt: CHECKED_AT,
    isRecording: true,
    periods: periods,
    days: [],
    gaps: [],
    changes: [],
  };
}

describe("a finding's id, read whole", () => {
  test("is read up to the length the record keeps it at", () => {
    expect(INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH).toBe(
      ColumnLength.LongText,
    );
  });

  test("a certificate's finding for a 253-character domain keeps its id, and finds its open period", () => {
    const domain: string = domainOf(253, "example.com");
    const facts: InstallationHealthFacts = factsWithCertificates([domain]);
    const built: InstallationHealthFinding =
      InstallationHealthUtil.evaluate(facts)[0]!;
    const read: InstallationHealthAnswer = readBack(facts);

    expect(domain).toHaveLength(253);
    expect(built.id).toBe(
      `${InstallationHealthFindingId.TlsCertificateExpiry}-${domain}`,
    );
    expect(idsOf(read)).toEqual([built.id]);

    // The record keeps the id as the server built it (RecordFindings).
    const history: InstallationHealthHistoryAnswer = historyOf([
      periodOf(built),
    ]);

    expect(
      getInstallationHealthOpenPeriod({
        history: history,
        findingKey: read.findings[0]!.id,
      })?.openedAt,
    ).toBe("2026-12-05T08:00:00.000Z");
  });

  test("two long domains that differ only near their end keep an id each", () => {
    const first: string = domainOf(200, "first.example.com");
    const second: string = domainOf(200, "other.example.com");
    const read: InstallationHealthAnswer = readBack(
      factsWithCertificates([first, second]),
    );

    expect(first.slice(0, 150)).toBe(second.slice(0, 150));
    expect(new Set(idsOf(read)).size).toBe(2);
    expect(idsOf(read)).toEqual([
      `${InstallationHealthFindingId.TlsCertificateExpiry}-${first}`,
      `${InstallationHealthFindingId.TlsCertificateExpiry}-${second}`,
    ]);
  });

  test("a short id reads as it always did", () => {
    const read: InstallationHealthAnswer = readBack(
      factsWithCertificates(["status.example.com"]),
    );

    expect(idsOf(read)).toEqual([
      `${InstallationHealthFindingId.TlsCertificateExpiry}-status.example.com`,
    ]);
  });

  test("an id longer than the record's column is read by its start, as the record keeps it", () => {
    const id: string = `network-unreachable-email-${"h".repeat(600)}-587`;
    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [
          {
            id: id,
            level: InstallationHealthLevel.Warn,
            title: "Network",
            words: "OneUptime cannot reach {{host}}.",
            fix: null,
            values: { host: "h" },
          },
        ],
        checked: [],
        version: { current: "18.4.0" },
        checkedAt: CHECKED_AT,
      });

    expect(read?.findings[0]?.id).toBe(
      id.slice(0, INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH),
    );
  });
});
