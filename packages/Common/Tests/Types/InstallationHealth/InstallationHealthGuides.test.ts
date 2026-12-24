import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  LIVE_UPDATES_GUIDE_ON_KUBERNETES,
  ONEUPTIME_HEALTH_GUIDE_PAGE,
  ONEUPTIME_HEALTH_GUIDES,
} from "../../../Types/InstallationHealth/InstallationHealthGuides";
import { ServerSendingState } from "../../../Types/ServerSending/ServerSendingStatus";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * EVERY FINDING LINKS ITS GUIDE (#12794).
 *
 * Each catalogue entry names a guide (INSTALLATION_HEALTH_WORDS), and every
 * finding links its entry's unless its builder names another: the findings
 * that never linked one - the datastores, Valkey, PostgreSQL, ClickHouse,
 * the probes, the certificates, the license, the messaging channels - link
 * their section of the OneUptime Health page now. A finding that is one of
 * many of its kind ("valkey-memory-queue", "tls-certificate-expiry-<domain>")
 * links its kind's. That each guide is a section of the docs, and covers
 * both installs, App/Tests/FeatureSet/Docs/InstallationHealthGuides.test.ts
 * holds.
 */

// A server with nothing to say.
const healthyFacts: (
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts> = {},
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
    ...overrides,
  };
};

const guidesOf: (
  facts: InstallationHealthFacts,
) => Array<{ id: string; guidePath: string | null }> = (
  facts: InstallationHealthFacts,
): Array<{ id: string; guidePath: string | null }> => {
  return InstallationHealthUtil.evaluate(facts).map(
    (
      finding: InstallationHealthFinding,
    ): { id: string; guidePath: string | null } => {
      return { id: finding.id, guidePath: finding.guidePath };
    },
  );
};

describe("the guide of a finding", () => {
  test("every entry of the catalogue names one, on the docs this server serves", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      expect({ id: id, guide: INSTALLATION_HEALTH_WORDS[id].guide }).toEqual({
        id: id,
        guide: expect.stringMatching(/^\/docs\/[a-z-]+\/[a-z-]+(#[\w-]+)?$/),
      });
    }

    // Most are sections of the OneUptime Health page.
    expect(
      Object.values(ONEUPTIME_HEALTH_GUIDES).every((guide: string): boolean => {
        return guide.startsWith(`${ONEUPTIME_HEALTH_GUIDE_PAGE}#`);
      }),
    ).toBe(true);
  });

  test("a finding that is one of many of its kind links its kind's guide; one of no kind, none", () => {
    expect(InstallationHealthUtil.getGuide("valkey-memory-queue", null)).toBe(
      ONEUPTIME_HEALTH_GUIDES.valkeyMemory,
    );
    expect(
      InstallationHealthUtil.getGuide("queue-backlog-ProbeIngest", null),
    ).toBe(INSTALLATION_HEALTH_GUIDES.queueWorkers);
    expect(
      InstallationHealthUtil.getGuide(
        "global-probe-devices-behind-0b6f0e9e-8c6a-4d3c-9a4e-5c1f1b2a3c4d",
        null,
      ),
    ).toBe(INSTALLATION_HEALTH_GUIDES.probeBehind);
    expect(
      InstallationHealthUtil.getGuide(
        "tls-certificate-expiry-status.example.com",
        null,
      ),
    ).toBe(ONEUPTIME_HEALTH_GUIDES.tlsCertificate);
    expect(
      InstallationHealthUtil.getGuide(
        "telemetry-refused-buffer-project-0b6f0e9e",
        null,
      ),
    ).toBe(ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull);

    // The longest kind it is: a Valkey's memory, not Valkey that does not answer.
    expect(InstallationHealthUtil.getGuide("valkey", null)).toBe(
      ONEUPTIME_HEALTH_GUIDES.valkey,
    );

    // A step of the server setup checklist, or a word that only starts like a kind.
    expect(InstallationHealthUtil.getGuide("setup-email", null)).toBeNull();
    expect(InstallationHealthUtil.getGuide("valkeys", null)).toBeNull();
  });

  test("each install's own, where its entry has one, and the entry's guide while the server cannot tell", () => {
    const id: InstallationHealthFindingId =
      InstallationHealthFindingId.LiveUpdatesCutOff;

    expect(
      InstallationHealthUtil.getGuide(id, ServerInstallKind.DockerCompose),
    ).toBe(INSTALLATION_HEALTH_GUIDES.proxy);
    expect(
      InstallationHealthUtil.getGuide(id, ServerInstallKind.Kubernetes),
    ).toBe(LIVE_UPDATES_GUIDE_ON_KUBERNETES);
    expect(InstallationHealthUtil.getGuide(id, ServerInstallKind.Unknown)).toBe(
      ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    );
    expect(InstallationHealthUtil.getGuide(id, undefined)).toBe(
      ONEUPTIME_HEALTH_GUIDES.liveUpdates,
    );

    // An entry with one guide for both: the same on each.
    for (const installKind of Object.values(ServerInstallKind)) {
      expect(
        InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.ClickhouseDisk,
          installKind,
        ),
      ).toBe(ONEUPTIME_HEALTH_GUIDES.clickhouseDisk);
    }
  });

  test("a finding built without a guide links its entry's; one that names its own, or none, keeps it", () => {
    const base: {
      id: string;
      level: InstallationHealthLevel;
      title: string;
      words: string;
      fix: string | null;
    } = {
      id: `${InstallationHealthFindingId.ValkeyMemory}-queue`,
      level: InstallationHealthLevel.Warn,
      title: "Valkey memory",
      words: "Queue Valkey is using 85% of its memory.",
      fix: null,
    };

    expect(InstallationHealthUtil.finding(base).guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.valkeyMemory,
    );
    expect(
      InstallationHealthUtil.finding({
        ...base,
        guidePath: "/docs/self-hosted/architecture",
      }).guidePath,
    ).toBe("/docs/self-hosted/architecture");
    expect(
      InstallationHealthUtil.finding({ ...base, guidePath: null }).guidePath,
    ).toBeNull();
  });

  test("the findings that linked no guide link their section of the OneUptime Health page", () => {
    expect(
      guidesOf(
        healthyFacts({
          isPostgresConnected: false,
          isClickhouseConnected: false,
          isValkeyConnected: false,
          migrations: null,
        }),
      ),
    ).toEqual([
      { id: "postgres", guidePath: ONEUPTIME_HEALTH_GUIDES.postgres },
      { id: "clickhouse", guidePath: ONEUPTIME_HEALTH_GUIDES.clickhouse },
      { id: "valkey", guidePath: ONEUPTIME_HEALTH_GUIDES.valkey },
    ]);

    expect(
      guidesOf(
        healthyFacts({
          valkeyHealth: { maxMemoryPolicy: "allkeys-lru" },
          queueValkeyHealth: { maxMemoryPolicy: "volatile-lru" },
        }),
      ),
    ).toEqual([
      {
        id: "valkey-eviction-policy",
        guidePath: ONEUPTIME_HEALTH_GUIDES.valkeyEvictionPolicy,
      },
      {
        id: "valkey-eviction-policy-queue",
        guidePath: ONEUPTIME_HEALTH_GUIDES.valkeyEvictionPolicy,
      },
    ]);

    expect(
      guidesOf(
        healthyFacts({
          tlsCertificateIssues: [
            {
              domain: "status.example.com",
              status: "expired",
              daysUntilExpiry: -2,
              recentOrderFailures: 0,
            },
          ],
          enterpriseLicense: {
            isEnterpriseLoaded: true,
            isBillingEnabled: false,
            status: "expired",
          },
          extendedSendingChannels: [
            {
              channel: "telegram",
              state: ServerSendingState.Failing,
              lastFailure: "403 Forbidden",
            },
          ],
        }),
      ),
    ).toEqual(
      expect.arrayContaining([
        {
          id: "tls-certificate-expiry-status.example.com",
          guidePath: ONEUPTIME_HEALTH_GUIDES.tlsCertificate,
        },
        {
          id: InstallationHealthFindingId.EnterpriseLicenseExpiring,
          guidePath: ONEUPTIME_HEALTH_GUIDES.enterpriseLicense,
        },
        {
          id: `${InstallationHealthFindingId.ExtendedSendingChannelFailing}-telegram`,
          guidePath: ONEUPTIME_HEALTH_GUIDES.messagingChannel,
        },
      ]),
    );
  });

  test("a finding whose builder names a guide of its own keeps it", () => {
    expect(
      guidesOf(
        healthyFacts({
          version: {
            current: "1.0.0",
            latest: "1.0.1",
            isUpdateAvailable: true,
            isUpdateCheckDisabled: false,
          },
        }),
      ),
    ).toEqual([
      {
        id: InstallationHealthFindingId.UpdateAvailable,
        guidePath: INSTALLATION_HEALTH_GUIDES.upgrading,
      },
    ]);
  });
});
