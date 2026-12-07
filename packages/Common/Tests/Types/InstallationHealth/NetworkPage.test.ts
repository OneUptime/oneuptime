import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { CertificateOrderFailureCause } from "../../../Types/CustomDomain/CertificateOrderFailureCause";
import AddressCheckUtil, {
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
  AddressCheckStepResult,
} from "../../../Types/InstallationHealth/AddressCheck";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_NETWORK_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthTlsCertificateIssue,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import NetworkPageUtil, {
  NETWORK_PAGE_ANSWER_WORDS,
  NETWORK_PAGE_FAILURE_CAUSE_TITLES,
  NETWORK_PAGE_NO_ANSWER,
  NETWORK_PAGE_PROXY_NAMES,
  NETWORK_PAGE_TITLES,
  NETWORK_PAGE_WORDS,
  NetworkPageAnswer,
  NetworkPageCertificateFact,
  NetworkPageCustomDomainCounts,
  NetworkPageFacts,
  NetworkPageRow,
  NetworkPageRowState,
} from "../../../Types/InstallationHealth/NetworkPage";
import {
  PROXY_FIXES,
  ProxyFixKind,
} from "../../../Types/InstallationHealth/ProxyFixes";
import { ServedCertificateState } from "../../../Types/InstallationHealth/ServedCertificate";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * ADMIN > HEALTH > NETWORK & DOMAINS, AS ROWS (#12982).
 *
 * The server reads the facts and builds each part's findings with OneUptime
 * Health's catalogue; the page lays them out in rows. A row that failed is
 * red and carries the finding: the words and the fix `npm run doctor` and
 * diagnose.sh say of the same failure, for the proxy the check named.
 */

const REPOSITORY: string = path.join(__dirname, "../../../..");
const LOCALES_DIR: string = path.join(
  REPOSITORY,
  "App/FeatureSet/AdminDashboard/src/Locales",
);

const ADDRESS: string = "https://oneuptime.example.com";
const READ_AT: Date = new Date("2026-12-06T10:00:00.000Z");

const step: (data: {
  step: AddressCheckStep;
  outcome: AddressCheckOutcome;
  reason?: AddressCheckReason | null;
  status?: number | null;
  error?: string | null;
  bytes?: number | null;
  value?: string | null;
}) => AddressCheckStepResult = (data: {
  step: AddressCheckStep;
  outcome: AddressCheckOutcome;
  reason?: AddressCheckReason | null;
  status?: number | null;
  error?: string | null;
  bytes?: number | null;
  value?: string | null;
}): AddressCheckStepResult => {
  return AddressCheckUtil.stepOf(data);
};

// Behind Nginx that passes no Upgrade header on: everything else gets through.
const behindNginxWithoutUpgrade: () => AddressCheckResult =
  (): AddressCheckResult => {
    return {
      checkedAt: "2026-12-06T09:59:00.000Z",
      address: ADDRESS,
      proxy: AddressCheckProxy.Nginx,
      server: "nginx/1.24.0",
      proxyHeaders: [],
      forwardedForCount: 2,
      steps: [
        step({
          step: AddressCheckStep.Dns,
          outcome: AddressCheckOutcome.Ok,
          value: "203.0.113.10",
        }),
        step({
          step: AddressCheckStep.Reach,
          outcome: AddressCheckOutcome.Ok,
          status: 200,
        }),
        step({
          step: AddressCheckStep.Host,
          outcome: AddressCheckOutcome.Ok,
          value: "oneuptime.example.com",
        }),
        step({
          step: AddressCheckStep.ForwardedProto,
          outcome: AddressCheckOutcome.Ok,
        }),
        step({
          step: AddressCheckStep.WebSocket,
          outcome: AddressCheckOutcome.Failed,
          reason: AddressCheckReason.UpgradeDropped,
          status: 400,
        }),
        step({
          step: AddressCheckStep.RequestSize,
          outcome: AddressCheckOutcome.Ok,
          bytes: 50 * 1000 * 1000,
        }),
        step({
          step: AddressCheckStep.Grpc,
          outcome: AddressCheckOutcome.Ok,
        }),
        step({
          step: AddressCheckStep.Hsts,
          outcome: AddressCheckOutcome.Ok,
          value: "max-age=31536000",
        }),
      ],
    };
  };

const host: (
  data: Partial<NetworkCheckHostResult> & {
    service: NetworkCheckService;
    host: string;
    outcome: NetworkCheckOutcome;
  },
) => NetworkCheckHostResult = (
  data: Partial<NetworkCheckHostResult> & {
    service: NetworkCheckService;
    host: string;
    outcome: NetworkCheckOutcome;
  },
): NetworkCheckHostResult => {
  return {
    port: 443,
    isTls: true,
    usesProxy: true,
    via: null,
    latencyMs: null,
    addresses: [],
    issuer: null,
    error: null,
    ...data,
  };
};

const ACME: string = "acme-v02.api.letsencrypt.org";

// Let's Encrypt dropped by a firewall; the update check reached.
const acmeBlocked: (via: string | null) => NetworkCheckResult = (
  via: string | null,
): NetworkCheckResult => {
  return {
    checkedAt: "2026-12-06T09:59:30.000Z",
    resolvers: ["127.0.0.11"],
    hosts: [
      host({
        service: NetworkCheckService.Certificates,
        host: ACME,
        outcome: via
          ? NetworkCheckOutcome.ProxyFailed
          : NetworkCheckOutcome.TimedOut,
        via: via,
        error: via ? "HTTP 407" : "ETIMEDOUT",
      }),
      host({
        service: NetworkCheckService.Updates,
        host: "api.github.com",
        outcome: NetworkCheckOutcome.Reachable,
        via: via,
        latencyMs: 84,
        issuer: "Sectigo",
      }),
    ],
  };
};

const facts: (data?: Partial<NetworkPageFacts>) => NetworkPageFacts = (
  data: Partial<NetworkPageFacts> = {},
): NetworkPageFacts => {
  return {
    installKind: ServerInstallKind.DockerCompose,
    publicAddress: ADDRESS,
    address: null,
    servedCertificate: null,
    visitors: null,
    customDomainCounts: null,
    customDomainCertificates: null,
    tlsCertificateIssues: null,
    network: null,
    ...data,
  };
};

const pageOf: (data?: Partial<NetworkPageFacts>) => NetworkPageAnswer = (
  data: Partial<NetworkPageFacts> = {},
): NetworkPageAnswer => {
  // As the page reads it: through JSON, as the API sends it.
  const page: NetworkPageAnswer | null = NetworkPageUtil.parse(
    JSON.parse(
      JSON.stringify(
        NetworkPageUtil.build({ facts: facts(data), readAt: READ_AT }),
      ),
    ),
  );

  expect(page).not.toBeNull();

  return page!;
};

const rowOf: (rows: Array<NetworkPageRow>, key: string) => NetworkPageRow = (
  rows: Array<NetworkPageRow>,
  key: string,
): NetworkPageRow => {
  const row: NetworkPageRow | undefined = rows.find(
    (candidate: NetworkPageRow): boolean => {
      return candidate.key === key;
    },
  );

  expect(row).toBeDefined();

  return row!;
};

const filled: (finding: InstallationHealthFinding | null) => {
  sentence: string;
  fix: string | null;
} = (
  finding: InstallationHealthFinding | null,
): { sentence: string; fix: string | null } => {
  expect(finding).not.toBeNull();

  return { sentence: finding!.sentence, fix: finding!.fixSentence };
};

describe("Your address", () => {
  test("a proxy that strips the Upgrade headers turns the WebSocket row red, with the fix for the proxy it is", () => {
    const page: NetworkPageAnswer = pageOf({
      address: behindNginxWithoutUpgrade(),
    });
    const rows: Array<NetworkPageRow> = NetworkPageUtil.getAddressRows(page);
    const webSocket: NetworkPageRow = rowOf(rows, AddressCheckStep.WebSocket);

    expect(webSocket.title).toBe(NETWORK_PAGE_TITLES.webSocket);
    expect(webSocket.state).toBe(NetworkPageRowState.Failed);
    expect(webSocket.finding?.id).toBe(
      InstallationHealthFindingId.ProxyBlocksWebSocket,
    );
    expect(filled(webSocket.finding).fix).toBe(
      PROXY_FIXES[ProxyFixKind.WebSocket].byProxy[AddressCheckProxy.Nginx],
    );

    // Everything else got through, and says what it saw.
    for (const key of [
      AddressCheckStep.Dns,
      AddressCheckStep.Reach,
      AddressCheckStep.Host,
      AddressCheckStep.ForwardedProto,
      AddressCheckStep.RequestSize,
      AddressCheckStep.Grpc,
      AddressCheckStep.Hsts,
    ]) {
      expect(rowOf(rows, key).state).toBe(NetworkPageRowState.Ok);
      expect(rowOf(rows, key).finding).toBeNull();
    }

    expect(rowOf(rows, AddressCheckStep.Dns).detail).toEqual({
      words: NETWORK_PAGE_WORDS.resolvesTo,
      values: { addresses: "203.0.113.10" },
    });
    expect(rowOf(rows, AddressCheckStep.RequestSize).detail).toEqual({
      words: NETWORK_PAGE_WORDS.bodyGotThrough,
      values: { size: "50 MB" },
    });
  });

  test("the row says the words `npm run doctor` and diagnose.sh print for the same failure", () => {
    const result: AddressCheckResult = behindNginxWithoutUpgrade();
    const page: NetworkPageAnswer = pageOf({ address: result });
    const printed: InstallationHealthFinding | undefined =
      InstallationHealthUtil.parseAnswer({
        findings: JSON.parse(
          JSON.stringify(
            // What POST /admin/health/address-check answers the doctor with.
            NetworkPageUtil.build({
              facts: facts({ address: result }),
              readAt: READ_AT,
            }).findings.address,
          ),
        ),
      })?.findings[0];

    expect(
      rowOf(NetworkPageUtil.getAddressRows(page), AddressCheckStep.WebSocket)
        .finding?.sentence,
    ).toBe(printed?.sentence);
  });

  test("a body refused at 5 MB turns its row red with client_max_body_size 50M", () => {
    const result: AddressCheckResult = behindNginxWithoutUpgrade();
    result.steps = result.steps.map(
      (entry: AddressCheckStepResult): AddressCheckStepResult => {
        return entry.step === AddressCheckStep.RequestSize
          ? step({
              step: AddressCheckStep.RequestSize,
              outcome: AddressCheckOutcome.Failed,
              reason: AddressCheckReason.TooLarge,
              status: 413,
              bytes: 5 * 1000 * 1000,
            })
          : entry;
      },
    );

    const row: NetworkPageRow = rowOf(
      NetworkPageUtil.getAddressRows(pageOf({ address: result })),
      AddressCheckStep.RequestSize,
    );

    expect(row.state).toBe(NetworkPageRowState.Failed);
    expect(row.finding?.id).toBe(
      InstallationHealthFindingId.ProxyLimitsRequestSize,
    );
    expect(row.finding?.fixSentence).toContain("client_max_body_size 50M");
  });

  test("an address this server cannot open is worth a look, in the doctor's words and with its fix", () => {
    const result: AddressCheckResult = {
      ...behindNginxWithoutUpgrade(),
      proxy: null,
      forwardedForCount: null,
      steps: [
        step({
          step: AddressCheckStep.Dns,
          outcome: AddressCheckOutcome.Ok,
          value: "203.0.113.10",
        }),
        AddressCheckUtil.notChecked(
          AddressCheckStep.Reach,
          AddressCheckReason.NoAnswer,
          "ECONNREFUSED",
        ),
        ...[
          AddressCheckStep.Host,
          AddressCheckStep.ForwardedProto,
          AddressCheckStep.WebSocket,
          AddressCheckStep.RequestSize,
          AddressCheckStep.Grpc,
          AddressCheckStep.Hsts,
        ].map((name: AddressCheckStep): AddressCheckStepResult => {
          return AddressCheckUtil.notChecked(
            name,
            AddressCheckReason.Unreachable,
          );
        }),
      ],
    };
    const rows: Array<NetworkPageRow> = NetworkPageUtil.getAddressRows(
      pageOf({ address: result }),
    );
    const reach: NetworkPageRow = rowOf(rows, AddressCheckStep.Reach);

    expect(reach.state).toBe(NetworkPageRowState.Warn);
    expect(reach.detail).toEqual({
      words: NETWORK_PAGE_WORDS.unreachable,
      values: {
        address: ADDRESS,
        answer: NETWORK_PAGE_ANSWER_WORDS["ECONNREFUSED"],
      },
    });
    expect(reach.fix).toBe(NETWORK_PAGE_WORDS.unreachableFix);
    expect(rowOf(rows, AddressCheckStep.WebSocket)).toMatchObject({
      state: NetworkPageRowState.NotChecked,
      detail: { words: NETWORK_PAGE_WORDS.notReached },
    });
  });

  test("another server answering at the address is to fix", () => {
    const result: AddressCheckResult = {
      ...behindNginxWithoutUpgrade(),
      steps: [
        step({
          step: AddressCheckStep.Dns,
          outcome: AddressCheckOutcome.Ok,
          value: "198.51.100.4",
        }),
        step({
          step: AddressCheckStep.Reach,
          outcome: AddressCheckOutcome.Failed,
          reason: AddressCheckReason.NotPassedOn,
          status: 404,
        }),
      ],
    };
    const reach: NetworkPageRow = rowOf(
      NetworkPageUtil.getAddressRows(pageOf({ address: result })),
      AddressCheckStep.Reach,
    );

    expect(reach.state).toBe(NetworkPageRowState.Failed);
    expect(reach.detail).toEqual({
      words: NETWORK_PAGE_WORDS.notThisOneUptime,
      values: { address: ADDRESS, answer: "HTTP 404" },
    });
    expect(reach.fix).toBe(NETWORK_PAGE_WORDS.notThisOneUptimeFix);
  });

  test("the doctor says reaching the address, and not, in the same words and with the same fixes", () => {
    const doctor: string = fs.readFileSync(
      path.join(REPOSITORY, "../Scripts/Install/Doctor.js"),
      "utf8",
    );
    /*
     * What an address answered, in the words every doctor says OneUptime's
     * answer in: answerOf, in ServerFindings.js, which npm run doctor,
     * oneuptime doctor --kubernetes and diagnose.sh's copy of it use
     * (#12819).
     */
    const serverFindings: string = fs.readFileSync(
      path.join(REPOSITORY, "../Scripts/Install/ServerFindings.js"),
      "utf8",
    );
    const asTheDoctorWritesIt: (words: string) => string = (
      words: string,
    ): string => {
      return words
        .replace("{{address}}", "${publicUrl}")
        .replace("{{answer}}", "${answerOf(response)}");
    };

    for (const words of [
      NETWORK_PAGE_WORDS.reaches,
      NETWORK_PAGE_WORDS.unreachable,
      NETWORK_PAGE_WORDS.unreachableFix,
      NETWORK_PAGE_WORDS.notThisOneUptime,
      NETWORK_PAGE_WORDS.notThisOneUptimeFix,
    ]) {
      expect(doctor).toContain(asTheDoctorWritesIt(words));
    }

    // The doctor's answerOf is that one, and no copy of its own.
    expect(doctor).toMatch(
      /const \{[^}]*\banswerOf,[^}]*\} = require\("\.\/ServerFindings"\);/,
    );
    expect(doctor).not.toMatch(/\bconst answerOf\b/);

    // And what the address answered, as answerOf words it.
    for (const [code, words] of Object.entries(NETWORK_PAGE_ANSWER_WORDS)) {
      expect(serverFindings).toContain(`${code}: "${words}"`);
    }

    expect(serverFindings).toContain(`return "${NETWORK_PAGE_NO_ANSWER}";`);
  });

  test("a loopback HOST is checked by nobody, and says so", () => {
    const result: AddressCheckResult = {
      checkedAt: "2026-12-06T09:59:00.000Z",
      address: "http://localhost",
      proxy: null,
      server: null,
      proxyHeaders: [],
      forwardedForCount: null,
      steps: Object.values(AddressCheckStep).map(
        (name: AddressCheckStep): AddressCheckStepResult => {
          return AddressCheckUtil.notChecked(
            name,
            AddressCheckReason.LoopbackHost,
          );
        },
      ),
    };
    const rows: Array<NetworkPageRow> = NetworkPageUtil.getAddressRows(
      pageOf({ address: result }),
    );

    for (const name of Object.values(AddressCheckStep)) {
      expect(rowOf(rows, name)).toMatchObject({
        state: NetworkPageRowState.NotChecked,
        detail: {
          words: NETWORK_PAGE_WORDS.loopbackHost,
          values: { host: "localhost" },
        },
        finding: null,
      });
    }
  });

  test("nothing checked in the last day: every row says so, and none is a failure", () => {
    const rows: Array<NetworkPageRow> =
      NetworkPageUtil.getAddressRows(pageOf());

    expect(rows.length).toBe(Object.values(AddressCheckStep).length + 1);

    for (const row of rows) {
      expect(row.state).toBe(NetworkPageRowState.NotChecked);
    }
  });

  test("the certificate people get: who issued it and when it expires, or the finding when browsers refuse it", () => {
    const ok: NetworkPageRow = rowOf(
      NetworkPageUtil.getAddressRows(
        pageOf({
          servedCertificate: {
            state: ServedCertificateState.Ok,
            address: "oneuptime.example.com",
            issuer: "Let's Encrypt",
            expiresAt: "2027-02-01T00:00:00.000Z",
            daysUntilExpiry: 57,
            checkedAt: "2026-12-06T10:00:00.000Z",
          },
        }),
      ),
      "certificate",
    );

    expect(ok.state).toBe(NetworkPageRowState.Ok);
    expect(ok.detail).toEqual({
      words: NETWORK_PAGE_WORDS.certificate,
      values: {
        issuer: "Let's Encrypt",
        expiresAt: "2027-02-01T00:00:00.000Z",
      },
    });

    const refused: NetworkPageRow = rowOf(
      NetworkPageUtil.getAddressRows(
        pageOf({
          servedCertificate: {
            state: ServedCertificateState.Untrusted,
            address: "oneuptime.example.com",
            issuer: "OneUptime Ingress",
            reason: "DEPTH_ZERO_SELF_SIGNED_CERT",
            checkedAt: "2026-12-06T10:00:00.000Z",
          },
        }),
      ),
      "certificate",
    );

    expect(refused.state).toBe(NetworkPageRowState.Failed);
    expect(refused.finding?.id).toBe(
      InstallationHealthFindingId.TlsServedCertificate,
    );
  });

  test("no certificate read: over plain HTTP none is served, otherwise it could not be read; neither is a failure", () => {
    const certificateOf: (publicAddress: string) => NetworkPageRow = (
      publicAddress: string,
    ): NetworkPageRow => {
      return rowOf(
        NetworkPageUtil.getAddressRows(
          pageOf({ publicAddress: publicAddress, servedCertificate: null }),
        ),
        "certificate",
      );
    };

    expect(certificateOf("http://oneuptime.example.com")).toMatchObject({
      state: NetworkPageRowState.NotChecked,
      detail: { words: NETWORK_PAGE_WORDS.certificateOverHttp },
      finding: null,
    });
    expect(certificateOf(ADDRESS)).toMatchObject({
      state: NetworkPageRowState.NotChecked,
      detail: { words: NETWORK_PAGE_WORDS.certificateUnread },
      finding: null,
    });
  });
});

describe("Outbound", () => {
  test("Let's Encrypt blocked turns its row red, naming the host, the route and the fix", () => {
    const rows: Array<NetworkPageRow> = NetworkPageUtil.getOutboundRows(
      pageOf({ network: acmeBlocked(null) }),
    );
    const acme: NetworkPageRow = rowOf(
      rows,
      `${NetworkCheckService.Certificates}-${ACME}-443`,
    );

    expect(acme.state).toBe(NetworkPageRowState.Failed);
    expect(acme.target).toBe(`${ACME}:443`);
    expect(acme.route).toEqual({
      words: NETWORK_PAGE_WORDS.direct,
      values: {},
    });
    const named: (template: string) => string = (template: string): string => {
      return template
        .split("{{host}}")
        .join(ACME)
        .split("{{port}}")
        .join("443");
    };

    expect(filled(acme.finding)).toEqual({
      sentence: named(INSTALLATION_HEALTH_NETWORK_WORDS.timedOut),
      fix: named(
        InstallationHealthUtil.getFix(
          InstallationHealthFindingId.NetworkUnreachable,
          ServerInstallKind.DockerCompose,
        ),
      ),
    });

    // The update check got through, and says how fast.
    expect(
      rowOf(rows, `${NetworkCheckService.Updates}-api.github.com-443`),
    ).toMatchObject({
      state: NetworkPageRowState.Ok,
      latencyMs: 84,
      finding: null,
    });
  });

  test("through the outbound proxy: the row names the proxy, and what it answered", () => {
    const acme: NetworkPageRow = rowOf(
      NetworkPageUtil.getOutboundRows(
        pageOf({ network: acmeBlocked("proxy.corp.example:3128") }),
      ),
      `${NetworkCheckService.Certificates}-${ACME}-443`,
    );

    expect(acme.state).toBe(NetworkPageRowState.Failed);
    expect(acme.route).toEqual({
      words: NETWORK_PAGE_WORDS.throughProxy,
      values: { proxy: "proxy.corp.example:3128" },
    });
    expect(acme.finding?.id).toBe(
      `${InstallationHealthFindingId.NetworkProxyFailed}-${NetworkCheckService.Certificates}-${ACME}-443`,
    );
    expect(acme.finding?.sentence).toContain("(HTTP 407)");
  });

  test("names that do not resolve share the DNS finding, with the resolvers asked", () => {
    const network: NetworkCheckResult = {
      checkedAt: "2026-12-06T09:59:30.000Z",
      resolvers: ["10.0.0.2"],
      hosts: [
        host({
          service: NetworkCheckService.Slack,
          host: "slack.com",
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "ENOTFOUND",
        }),
      ],
    };
    const slack: NetworkPageRow = rowOf(
      NetworkPageUtil.getOutboundRows(pageOf({ network: network })),
      `${NetworkCheckService.Slack}-slack.com-443`,
    );

    expect(slack.state).toBe(NetworkPageRowState.Failed);
    expect(slack.finding?.id).toBe(
      InstallationHealthFindingId.NetworkDnsFailed,
    );
    expect(slack.finding?.sentence).toContain("10.0.0.2");
  });

  test("no Network check in the last day: no rows, and nothing failed", () => {
    expect(NetworkPageUtil.getOutboundRows(pageOf())).toEqual([]);
  });
});

describe("Visitor addresses", () => {
  test("the hops OneUptime trusts against those the address check's request arrived with", () => {
    const rows: Array<NetworkPageRow> = NetworkPageUtil.getVisitorRows(
      pageOf({
        address: behindNginxWithoutUpgrade(),
        visitors: { trustedProxyHops: 1, windowDays: 30, sharedAddresses: [] },
      }),
    );

    expect(rowOf(rows, "trusted-proxy-hops").detail).toEqual({
      words: NETWORK_PAGE_WORDS.trustedProxyHops,
      values: { hops: "1" },
    });
    expect(rowOf(rows, "forwarded-for")).toMatchObject({
      state: NetworkPageRowState.Info,
      detail: {
        words: NETWORK_PAGE_WORDS.forwardedForDiffers,
        values: { count: "2", hops: "1" },
      },
    });
    expect(rowOf(rows, "shared-addresses")).toMatchObject({
      state: NetworkPageRowState.Ok,
      detail: {
        words: NETWORK_PAGE_WORDS.sharedAddressesNone,
        values: { days: "30" },
      },
      finding: null,
    });
    expect(rowOf(rows, "around-the-proxy").state).toBe(
      NetworkPageRowState.NotChecked,
    );
  });

  test("several people signing in from one private address: worth a look, with OneUptime Health's fix for this install", () => {
    const shared: NetworkPageRow = rowOf(
      NetworkPageUtil.getVisitorRows(
        pageOf({
          installKind: ServerInstallKind.Kubernetes,
          visitors: {
            trustedProxyHops: 1,
            windowDays: 30,
            sharedAddresses: [{ address: "10.42.0.1", people: 6 }],
          },
        }),
      ),
      "shared-addresses",
    );

    expect(shared.state).toBe(NetworkPageRowState.Warn);
    expect(shared.finding?.id).toBe(
      InstallationHealthFindingId.SharedVisitorAddresses,
    );
    expect(shared.finding?.fix).toBe(
      InstallationHealthUtil.getFix(
        InstallationHealthFindingId.SharedVisitorAddresses,
        ServerInstallKind.Kubernetes,
      ),
    );
  });

  test("sign-ins that could not be read are not checked, never none", () => {
    expect(
      rowOf(
        NetworkPageUtil.getVisitorRows(
          pageOf({
            visitors: {
              trustedProxyHops: 2,
              windowDays: 30,
              sharedAddresses: null,
            },
          }),
        ),
        "shared-addresses",
      ).state,
    ).toBe(NetworkPageRowState.NotChecked);
  });
});

describe("Custom domains", () => {
  const COUNTS: NetworkPageCustomDomainCounts = {
    total: 12,
    verified: 10,
    issued: 8,
    uploaded: 2,
  };

  const certificate: (
    data: Partial<NetworkPageCertificateFact> & { domain: string },
  ) => NetworkPageCertificateFact = (
    data: Partial<NetworkPageCertificateFact> & { domain: string },
  ): NetworkPageCertificateFact => {
    return {
      isPrimaryHost: false,
      status: "healthy",
      recentOrderFailures: 0,
      lastOrderCause: null,
      ...data,
    };
  };

  // HOST's own, failing to renew, as OneUptime Health reads it.
  const hostIssue: InstallationHealthTlsCertificateIssue = {
    domain: "oneuptime.example.com",
    status: "expiring_soon",
    daysUntilExpiry: 5,
    recentOrderFailures: 4,
    lastOrderError: null,
    isPrimaryHost: true,
    lastOrderCause: CertificateOrderFailureCause.Connection,
  };

  test("counted by state, with why renewals fail, most domains first; HOST's own certificate is Your address's", () => {
    const page: NetworkPageAnswer = pageOf({
      customDomainCounts: COUNTS,
      customDomainCertificates: NetworkPageUtil.countCustomDomainCertificates({
        certificates: [
          certificate({
            domain: "status.one.example",
            status: "expiring_soon",
            recentOrderFailures: 3,
            lastOrderCause: CertificateOrderFailureCause.CnameRemoved,
          }),
          certificate({
            domain: "status.two.example",
            recentOrderFailures: 1,
            lastOrderCause: CertificateOrderFailureCause.CnameRemoved,
          }),
          certificate({
            domain: "status.three.example",
            status: "expired",
            recentOrderFailures: 2,
            lastOrderCause: CertificateOrderFailureCause.Caa,
          }),
          // Expired and failing to renew, so read twice: one domain.
          certificate({
            domain: "Status.Three.Example",
            status: "expired",
            recentOrderFailures: 2,
            lastOrderCause: CertificateOrderFailureCause.Caa,
          }),
          certificate({ ...hostIssue }),
        ],
        uploadedExpiring: 1,
      }),
      tlsCertificateIssues: [hostIssue],
    });

    expect(page.customDomains).toEqual({
      total: 12,
      verified: 10,
      issued: 8,
      uploaded: 2,
      failing: 3,
      expiring: 2,
      uploadedExpiring: 1,
      reasons: [
        { cause: CertificateOrderFailureCause.CnameRemoved, domains: 2 },
        { cause: CertificateOrderFailureCause.Caa, domains: 1 },
      ],
    });

    // HOST's own: under Your address, on the certificate's row.
    expect(
      rowOf(NetworkPageUtil.getAddressRows(page), "certificate").finding?.id,
    ).toContain(InstallationHealthFindingId.TlsCertificateExpiry);
  });

  test("a project's custom domain is counted, never named: no finding on the page is about it (#13012)", () => {
    const page: NetworkPageAnswer = pageOf({
      customDomainCounts: COUNTS,
      customDomainCertificates: NetworkPageUtil.countCustomDomainCertificates({
        certificates: [
          certificate({
            domain: "status.one.example",
            status: "expired",
            recentOrderFailures: 3,
            lastOrderCause: CertificateOrderFailureCause.Connection,
          }),
        ],
        uploadedExpiring: 1,
      }),
      // Even from a reader that sends it beside HOST's.
      tlsCertificateIssues: [
        {
          domain: "status.one.example",
          status: "expired",
          daysUntilExpiry: 0,
          recentOrderFailures: 3,
          lastOrderError: "Timeout during connect (likely firewall problem)",
          isPrimaryHost: false,
          lastOrderCause: CertificateOrderFailureCause.Connection,
        },
      ],
    });

    expect(page.customDomains).toMatchObject({ failing: 1, expiring: 1 });
    expect(page.findings).toEqual({ address: [], visitors: [], outbound: [] });
    expect(JSON.stringify(page)).not.toContain("status.one.example");
  });

  test("custom domains that could not be counted say so: null, never none", () => {
    expect(pageOf().customDomains).toBeNull();
    // Their certificates unread: never shown as none failing.
    expect(pageOf({ customDomainCounts: COUNTS }).customDomains).toBeNull();
  });
});

describe("what the page reads back", () => {
  test("an answer that is not the page is none", () => {
    expect(NetworkPageUtil.parse(null)).toBeNull();
    expect(NetworkPageUtil.parse({ readAt: "yesterday" })).toBeNull();
    expect(NetworkPageUtil.parse([])).toBeNull();
  });

  test("Copy for support carries the whole page, each finding with its sentence and fix in English", () => {
    const page: NetworkPageAnswer = pageOf({
      address: behindNginxWithoutUpgrade(),
      network: acmeBlocked(null),
    });
    const copied: Record<string, unknown> = JSON.parse(
      NetworkPageUtil.toSupportText(page),
    ) as Record<string, unknown>;

    expect(copied["kind"]).toBe("oneuptime-network-and-domains");
    expect(copied["readAt"]).toBe(READ_AT.toISOString());
    // The fix as JSON writes it in a string: each quote and backslash escaped.
    expect(JSON.stringify(copied)).toContain(
      JSON.stringify(
        PROXY_FIXES[ProxyFixKind.WebSocket].byProxy[AddressCheckProxy.Nginx]!,
      ).slice(1, -1),
    );
    expect(JSON.stringify(copied)).toContain(
      `OneUptime could not connect to ${ACME} on port 443`,
    );
  });
});

describe("the page's words, in every language of the Admin Dashboard", () => {
  const ownWords: Array<string> = [
    ...Object.values(NETWORK_PAGE_TITLES),
    ...Object.values(NETWORK_PAGE_WORDS),
    ...Object.values(NETWORK_PAGE_ANSWER_WORDS),
    NETWORK_PAGE_NO_ANSWER,
    ...Object.values(NETWORK_PAGE_FAILURE_CAUSE_TITLES),
    ...Object.values(NETWORK_PAGE_PROXY_NAMES),
  ];

  test("each has a key in every locale, with the same placeholders", () => {
    const locales: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      });

    expect(locales.length).toBeGreaterThanOrEqual(18);

    for (const file of locales) {
      const strings: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"),
      ) as Record<string, string>;

      for (const words of ownWords) {
        expect({ file, words, has: typeof strings[words] }).toEqual({
          file,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(strings[words]!).sort()).toEqual(
          getTemplatePlaceholders(words).sort(),
        );
      }
    }
  });

  test("every cause of a failed order has its words", () => {
    for (const cause of Object.values(CertificateOrderFailureCause)) {
      expect(NETWORK_PAGE_FAILURE_CAUSE_TITLES[cause]).toBeTruthy();
    }
  });
});
