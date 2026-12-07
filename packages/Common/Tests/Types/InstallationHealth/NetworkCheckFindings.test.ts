import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES,
  INSTALLATION_HEALTH_NETWORK_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";

/*
 * WHAT NEEDS ATTENTION SAYS ABOUT THE NETWORK CHECK (#12778).
 *
 * The check asks only about the hosts the settings use, so each host it
 * cannot reach is a feature that is set up and will fail: a warning titled
 * by that feature, that says what stopped it - a connection refused,
 * dropped or with no route, a certificate not trusted (and who issued it),
 * the outbound proxy - and how to let it through. Names that do not
 * resolve are one warning that names the DNS servers asked. A host that
 * answered, or that was not checked, is nothing to say.
 */

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

// A Markdown heading's line: "## Other outbound connections".
const HEADING_LINE: RegExp = /^#+ /;

const hostOf: (
  host: Pick<NetworkCheckHostResult, "service" | "host" | "outcome"> &
    Partial<NetworkCheckHostResult>,
) => NetworkCheckHostResult = (
  host: Pick<NetworkCheckHostResult, "service" | "host" | "outcome"> &
    Partial<NetworkCheckHostResult>,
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
    ...host,
  };
};

const resultOf: (
  hosts: Array<NetworkCheckHostResult>,
  resolvers?: Array<string>,
) => NetworkCheckResult = (
  hosts: Array<NetworkCheckHostResult>,
  resolvers: Array<string> = ["127.0.0.11"],
): NetworkCheckResult => {
  return {
    checkedAt: "2026-12-04T10:00:00.000Z",
    resolvers: resolvers,
    hosts: hosts,
  };
};

// A server with nothing else to say.
const factsWith: (
  networkCheck: NetworkCheckResult | null | undefined,
) => InstallationHealthFacts = (
  networkCheck: NetworkCheckResult | null | undefined,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "1.0.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    networkCheck: networkCheck,
  };
};

const findingsOf: (
  hosts: Array<NetworkCheckHostResult>,
  resolvers?: Array<string>,
) => Array<InstallationHealthFinding> = (
  hosts: Array<NetworkCheckHostResult>,
  resolvers?: Array<string>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(factsWith(resultOf(hosts, resolvers)));
};

const onlyFinding: (
  host: NetworkCheckHostResult,
) => InstallationHealthFinding = (
  host: NetworkCheckHostResult,
): InstallationHealthFinding => {
  const findings: Array<InstallationHealthFinding> = findingsOf([host]);

  expect(findings).toHaveLength(1);

  return findings[0]!;
};

const TWILIO_REFUSED: NetworkCheckHostResult = hostOf({
  service: NetworkCheckService.SmsAndCalls,
  host: "api.twilio.com",
  outcome: NetworkCheckOutcome.Refused,
  addresses: ["203.0.113.7"],
  error: "ECONNREFUSED",
});

const readLocale: (locale: string) => Record<string, unknown> = (
  locale: string,
): Record<string, unknown> => {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
};

describe("what the Network check found, on What needs attention", () => {
  test("no check in the last day, or a reader that did not ask, is nothing to say", () => {
    expect(InstallationHealthUtil.evaluate(factsWith(null))).toEqual([]);
    expect(InstallationHealthUtil.evaluate(factsWith(undefined))).toEqual([]);
  });

  test("hosts that answered, and hosts that were not checked, are nothing to say", () => {
    expect(
      findingsOf([
        hostOf({
          service: NetworkCheckService.SmsAndCalls,
          host: "api.twilio.com",
          outcome: NetworkCheckOutcome.Reachable,
          latencyMs: 84,
          addresses: ["203.0.113.7"],
        }),
        hostOf({
          service: NetworkCheckService.SmsAndCalls,
          host: "sms-gateway.internal",
          port: 80,
          isTls: false,
          outcome: NetworkCheckOutcome.NotChecked,
          via: "proxy.corp.example:3128",
        }),
      ]),
    ).toEqual([]);
  });

  test("names that do not resolve: one warning that names each, once, and the DNS servers asked", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      [
        hostOf({
          service: NetworkCheckService.SmsAndCalls,
          host: "api.twilio.com",
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "ENOTFOUND",
        }),
        hostOf({
          service: NetworkCheckService.Email,
          host: "graph.microsoft.com",
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "EAI_AGAIN",
        }),
        hostOf({
          service: NetworkCheckService.MicrosoftTeams,
          host: "graph.microsoft.com",
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "EAI_AGAIN",
        }),
      ],
      ["10.0.0.2", "1.1.1.1"],
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe("network-dns-failed");
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.title).toBe("DNS");
    expect(findings[0]!.sentence).toBe(
      "The DNS servers this server uses (10.0.0.2, 1.1.1.1) gave no address for api.twilio.com, graph.microsoft.com, so OneUptime cannot connect there.",
    );
    expect(findings[0]!.fixSentence).toBe(
      "Check that the DNS servers OneUptime's containers ask (10.0.0.2, 1.1.1.1, from /etc/resolv.conf) can resolve api.twilio.com, graph.microsoft.com.",
    );
    expect(findings[0]!.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.network);
    expect(findings[0]!.adminPath).toBeNull();
  });

  test("names that do not resolve when no DNS server could be read: the words that name none", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf(
      [
        hostOf({
          service: NetworkCheckService.Slack,
          host: "slack.com",
          outcome: NetworkCheckOutcome.DnsFailed,
          error: "ENOTFOUND",
        }),
      ],
      [],
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.sentence).toBe(
      "The DNS servers this server uses gave no address for slack.com, so OneUptime cannot connect there.",
    );
    expect(findings[0]!.fixSentence).toBe(
      "Check that the DNS servers OneUptime's containers ask, in /etc/resolv.conf, can resolve slack.com.",
    );
  });

  test("SMS set up and Twilio blocked: a warning titled SMS and calls that names Twilio's API", () => {
    const finding: InstallationHealthFinding = onlyFinding(TWILIO_REFUSED);

    expect(finding.id).toBe(
      "network-unreachable-sms-and-calls-api.twilio.com-443",
    );
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("SMS and calls");
    expect(finding.sentence).toBe(
      "OneUptime could not connect to api.twilio.com on port 443: the connection was refused.",
    );
    expect(finding.fixSentence).toBe(
      "Allow OneUptime's server to connect to api.twilio.com on port 443 in the firewall, the security group or the Kubernetes NetworkPolicy, or set HTTPS_PROXY to the outbound proxy this network requires.",
    );
    expect(finding.values).toEqual({ host: "api.twilio.com", port: "443" });
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.network);
  });

  test("a connection dropped, or with no route: says which", () => {
    expect(
      onlyFinding({
        ...TWILIO_REFUSED,
        outcome: NetworkCheckOutcome.TimedOut,
        error: "ETIMEDOUT",
      }).sentence,
    ).toBe(
      "OneUptime could not connect to api.twilio.com on port 443: nothing answered in time, as when a firewall drops the connection.",
    );
    expect(
      onlyFinding({
        ...TWILIO_REFUSED,
        outcome: NetworkCheckOutcome.NoRoute,
        error: "ENETUNREACH",
      }).sentence,
    ).toBe(
      "OneUptime could not connect to api.twilio.com on port 443: this server has no network route to it.",
    );
  });

  test("a connection that failed otherwise: names what went wrong, or a dash when nothing said", () => {
    const llm: NetworkCheckHostResult = hostOf({
      service: NetworkCheckService.Ai,
      host: "llm.internal.example",
      port: 8443,
      outcome: NetworkCheckOutcome.Failed,
      error: "ERR_SOCKET_CLOSED",
    });

    const finding: InstallationHealthFinding = onlyFinding(llm);

    expect(finding.id).toBe("network-unreachable-ai-llm.internal.example-8443");
    expect(finding.title).toBe("LLM provider");
    expect(finding.sentence).toBe(
      "OneUptime could not connect to llm.internal.example on port 8443 (ERR_SOCKET_CLOSED).",
    );
    expect(onlyFinding({ ...llm, error: null }).sentence).toBe(
      "OneUptime could not connect to llm.internal.example on port 8443 (-).",
    );
  });

  test("email over SMTP: the fix never sends it through an outbound proxy", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      hostOf({
        service: NetworkCheckService.Email,
        host: "smtp.example.com",
        port: 587,
        isTls: false,
        usesProxy: false,
        outcome: NetworkCheckOutcome.TimedOut,
        error: "ETIMEDOUT",
      }),
    );

    expect(finding.id).toBe("network-unreachable-email-smtp.example.com-587");
    expect(finding.title).toBe("Email");
    expect(finding.fixSentence).toBe(
      "Allow OneUptime's server to connect to smtp.example.com on port 587 in the firewall, the security group or the Kubernetes NetworkPolicy: email over SMTP never goes through an outbound proxy.",
    );
  });

  test("a certificate not trusted: names who issued it, and the setting that trusts a certificate authority", () => {
    const host: NetworkCheckHostResult = hostOf({
      service: NetworkCheckService.Slack,
      host: "slack.com",
      outcome: NetworkCheckOutcome.TlsFailed,
      via: "proxy.corp.example:3128",
      issuer: "Corp Inspection CA (Example Corp)",
      error: "SELF_SIGNED_CERT_IN_CHAIN",
    });
    const finding: InstallationHealthFinding = onlyFinding(host);

    expect(finding.id).toBe("network-tls-failed-slack-slack.com-443");
    expect(finding.title).toBe("Slack");
    expect(finding.sentence).toBe(
      "OneUptime reached slack.com, but does not trust the certificate it was shown, issued by Corp Inspection CA (Example Corp): something on this network, such as a proxy, may be intercepting TLS.",
    );
    expect(finding.fixSentence).toBe(
      "If this network inspects TLS, have OneUptime trust its certificate authority: TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes. Otherwise check that slack.com is the right address.",
    );
    expect(finding.values["issuer"]).toBe("Corp Inspection CA (Example Corp)");

    // On an install that says which it is, only its own setting (#12974).
    const onCompose: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate({
        ...factsWith(resultOf([host])),
        installKind: ServerInstallKind.DockerCompose,
      });

    expect(onCompose[0]!.fixSentence).toBe(
      "If this network inspects TLS, name its certificate authority's PEM file in TRUSTED_CA_CERTIFICATES_FILE in config.env and run npm start. Otherwise check that slack.com is the right address.",
    );
  });

  test("a TLS handshake that failed before any certificate was shown: the handshake's words", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      hostOf({
        service: NetworkCheckService.Certificates,
        host: "acme-v02.api.letsencrypt.org",
        outcome: NetworkCheckOutcome.TlsFailed,
        error: "EPROTO",
      }),
    );

    expect(finding.title).toBe("Let's Encrypt");
    expect(finding.sentence).toBe(
      "OneUptime reached acme-v02.api.letsencrypt.org on port 443, but the TLS handshake failed (EPROTO).",
    );
    expect(finding.fixSentence).toBe(
      "Check that acme-v02.api.letsencrypt.org speaks TLS on port 443, and that nothing on this network interrupts the connection.",
    );
  });

  test("the outbound proxy that did not open the way: says what it answered", () => {
    const finding: InstallationHealthFinding = onlyFinding(
      hostOf({
        service: NetworkCheckService.Updates,
        host: "api.github.com",
        outcome: NetworkCheckOutcome.ProxyFailed,
        via: "proxy.corp.example:3128",
        error: "HTTP/1.1 403 Forbidden",
      }),
    );

    expect(finding.id).toBe("network-proxy-failed-updates-api.github.com-443");
    expect(finding.title).toBe("Update check");
    expect(finding.sentence).toBe(
      "The outbound proxy did not connect OneUptime to api.github.com on port 443 (HTTP/1.1 403 Forbidden).",
    );
    expect(finding.fixSentence).toBe(
      "Check that the outbound proxy set in HTTPS_PROXY lets OneUptime's server reach api.github.com on port 443.",
    );
  });

  test("each host is its own warning, beside the one for names that do not resolve", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      TWILIO_REFUSED,
      hostOf({
        service: NetworkCheckService.Telegram,
        host: "api.telegram.org",
        outcome: NetworkCheckOutcome.DnsFailed,
        error: "ENOTFOUND",
      }),
      hostOf({
        service: NetworkCheckService.Slack,
        host: "slack.com",
        outcome: NetworkCheckOutcome.Reachable,
        latencyMs: 31,
      }),
      hostOf({
        service: NetworkCheckService.License,
        host: "oneuptime.com",
        outcome: NetworkCheckOutcome.TimedOut,
        error: "ETIMEDOUT",
      }),
    ]);

    expect(
      findings
        .map((finding: InstallationHealthFinding): string => {
          return finding.id;
        })
        .sort(),
    ).toEqual([
      "network-dns-failed",
      "network-unreachable-license-oneuptime.com-443",
      "network-unreachable-sms-and-calls-api.twilio.com-443",
    ]);

    for (const finding of findings) {
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
    }
  });

  test("the answer carries them, and reads back", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: factsWith(
        resultOf([
          TWILIO_REFUSED,
          hostOf({
            service: NetworkCheckService.WhatsApp,
            host: "graph.facebook.com",
            outcome: NetworkCheckOutcome.TlsFailed,
            issuer: "Corp Inspection CA",
            error: "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
          }),
        ]),
      ),
      addressProof: null,
      checkedAt: "2026-12-04T10:00:00.000Z",
    });

    expect(answer.findings).toHaveLength(2);
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("the guide is a heading of the docs this server serves, about the outbound proxy and NO_PROXY", () => {
    const [page, anchor] = INSTALLATION_HEALTH_GUIDES.network
      .replace("/docs/", "")
      .split("#");
    const markdown: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en",
        `${page}.md`,
      ),
      "utf8",
    );
    const lines: Array<string> = markdown.split("\n");
    const at: number = lines.findIndex((line: string): boolean => {
      return (
        HEADING_LINE.test(line) &&
        line
          .replace(HEADING_LINE, "")
          .trim()
          .toLowerCase()
          .replace(/[^a-z0-9 -]/g, "")
          .replace(/ /g, "-") === anchor
      );
    });

    expect(at).toBeGreaterThan(-1);

    const section: string = lines
      .slice(at + 1)
      .join("\n")
      .split(/\n#{1,2} /)[0]!;

    expect(section).toContain("HTTPS_PROXY");
    expect(section).toContain("NO_PROXY");
    expect(section).toContain("SMTP");
  });
});

describe("its words", () => {
  const ids: Array<InstallationHealthFindingId> = [
    InstallationHealthFindingId.NetworkDnsFailed,
    InstallationHealthFindingId.NetworkUnreachable,
    InstallationHealthFindingId.NetworkTlsFailed,
    InstallationHealthFindingId.NetworkProxyFailed,
  ];

  test("a host's words and fix use only the host, its port and what went wrong; each ends as a sentence", () => {
    const hostWords: Array<string> = [
      INSTALLATION_HEALTH_NETWORK_WORDS.refused,
      INSTALLATION_HEALTH_NETWORK_WORDS.timedOut,
      INSTALLATION_HEALTH_NETWORK_WORDS.noRoute,
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NetworkUnreachable]
        .words,
    ];
    const unreachableFixes: Array<string> = [
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.NetworkUnreachable]
        .fix,
      INSTALLATION_HEALTH_NETWORK_WORDS.directFix,
    ];

    // Every way a connection fails takes either fix.
    for (const words of hostWords) {
      for (const fix of unreachableFixes) {
        for (const placeholder of getTemplatePlaceholders(fix)) {
          expect(getTemplatePlaceholders(words)).toContain(placeholder);
        }
      }

      expect(words.endsWith(".")).toBe(true);
    }

    for (const variant of [
      INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake,
      INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers,
    ]) {
      for (const placeholder of getTemplatePlaceholders(variant.fix)) {
        expect(getTemplatePlaceholders(variant.words)).toContain(placeholder);
      }

      expect(variant.words.endsWith(".")).toBe(true);
      expect(variant.fix.endsWith(".")).toBe(true);
    }

    for (const fix of unreachableFixes) {
      expect(fix.endsWith(".")).toBe(true);
    }
  });

  test.each(
    fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .map((file: string): string => {
        return file.replace(/\.json$/, "");
      }),
  )(
    "%s has each title, sentence and fix, with its placeholders",
    (locale: string) => {
      const words: Record<string, unknown> = readLocale(locale);
      const keys: Array<string> = [
        ...ids.flatMap((id: InstallationHealthFindingId): Array<string> => {
          const catalogue: { title: string; words: string; fix: string } =
            INSTALLATION_HEALTH_WORDS[id];

          return [catalogue.title, catalogue.words, catalogue.fix];
        }),
        INSTALLATION_HEALTH_NETWORK_WORDS.refused,
        INSTALLATION_HEALTH_NETWORK_WORDS.timedOut,
        INSTALLATION_HEALTH_NETWORK_WORDS.noRoute,
        INSTALLATION_HEALTH_NETWORK_WORDS.directFix,
        INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.words,
        INSTALLATION_HEALTH_NETWORK_WORDS.tlsHandshake.fix,
        INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers.words,
        INSTALLATION_HEALTH_NETWORK_WORDS.dnsWithoutResolvers.fix,
        ...Object.values(INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES),
      ];

      for (const key of keys) {
        expect({ locale, key, has: typeof words[key] }).toEqual({
          locale,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(words[key])).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }
    },
  );

  test("every feature the check asks about has its title", () => {
    for (const service of Object.values(NetworkCheckService)) {
      expect(
        INSTALLATION_HEALTH_NETWORK_SERVICE_TITLES[service].length,
      ).toBeGreaterThan(0);
    }
  });
});
