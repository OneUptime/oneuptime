import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
  INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX,
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX,
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON,
  INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_WORDS,
  INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT } from "../../../Types/InstallationHealth/ValkeyFindings";
import { DATASTORE_VERSION_WORDS } from "../../../Types/InstallationHealth/DatastoreVersionHealth";
import {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON,
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import {
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  getEncryptionSecretAdoptionWords,
} from "../../../Types/InstallationHealth/EncryptionSecretAdoption";
import { INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import {
  PROCESS_MIXED_VERSIONS_FIXES,
  PROCESS_ROLE_MISSING_FIX_ON,
  PROCESS_SETTINGS_DIFFER_FIXES,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { GLOBAL_PROBE_RELEASE_FIXES } from "../../../Types/InstallationHealth/ComponentVersions";
import {
  PROXY_FIXES_ON_QUICKSTART,
  ProxyFixKind,
} from "../../../Types/InstallationHealth/ProxyFixes";
import {
  INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX,
  INSTALLATION_HEALTH_CUSTOM_PROBE_FIX,
  INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX,
} from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import {
  ServedCertificateFact,
  ServedCertificateState,
} from "../../../Types/InstallationHealth/ServedCertificate";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  ProbeDevicePollCopy,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import { BUNDLED_GLOBAL_RUNNER_ID } from "../../../Types/Runner/BundledGlobalRunner";
import {
  WORKSPACE_APP_PROBLEM_WORDS,
  WorkspaceApp,
  WorkspaceAppProblem,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "../../../Types/InstallationHealth/InstallKindWords";
import { getMigrationFixOn } from "../../../Types/InstallationHealth/MigrateJob";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_SETTINGS,
  INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacitySettingSentence,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { QueueJobsRunBy } from "../../../Types/InstanceCapacity/QueueWait";
import {
  ServerInstallKind,
  ServerSetupCheckId,
  ServerSetupChecklistAnswer,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  NetworkCheckOutcome,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { TwilioCallbackKey } from "../../../Types/InstallationHealth/TwilioCallbacks";
import { PostgresVolumeSource } from "../../../Types/InstallationHealth/PostgresDisk";
import {
  createTranslator,
  fillTemplate,
  getTemplatePlaceholders,
  Translator,
} from "../../../Types/Translator";
import fs from "fs";
import path from "path";

/*
 * EVERY FIX, CAPACITY SETTING AND HINT NAMES THIS INSTALL'S STEPS ONLY
 * (#12793).
 *
 * OneUptime knows whether Docker Compose or Kubernetes runs it
 * (getServerInstallKind). A Docker Compose admin used to be told to raise
 * worker.keda.maxReplicas, which their install does not have, and a
 * Kubernetes admin to edit config.env. Now:
 *
 *   - on Docker Compose, no fix and no capacity setting names a Helm value
 *     or kubectl;
 *   - on Kubernetes, none names config.env or npm run;
 *   - a server that cannot tell, or a reader that was not told, says what
 *     it always said, naming both.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

// One of the installation's own scripts, as `npm run doctor` runs it.
function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

const ADMIN_LOCALES: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

// What only Docker Compose has, and what only the Helm chart and kubectl have.
const COMPOSE_ONLY: RegExp = /config\.env|npm (run|start)|docker-compose/;
const KUBERNETES_ONLY: RegExp =
  /\bHelm\b|\bhelm\b|kubectl|values\.yaml|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|scale\b)[a-z][A-Za-z]*/;

// What a Docker Compose admin is never told.
const HELM_OR_KUBECTL: RegExp = /Helm|helm |kubectl/;

// Kubernetes words: Helm values are camelCase paths, never a config.env setting.
const ENVIRONMENT_SETTING: RegExp = /^[A-Z][A-Z0-9_]*(=.*)?$/;

const ENGLISH: Translator = createTranslator(undefined, "en");

// A probe whose browser runner does not answer (#16934).
const WITHOUT_A_BROWSER: ProbeFleetDiagnosticsSummary = {
  probes: [
    {
      probeId: "33333333-3333-4333-8333-333333333333",
      probeName: "Probe-1",
      replicas: [
        parseProbeReplicaDiagnostics({
          instanceId: "a",
          hostname: "a",
          reportedAt: "2026-12-03T12:00:00.000Z",
          playwrightReady: false,
          playwrightError: "The browser runner did not answer.",
        })!,
      ],
      evaluation: {
        replicaCount: 1,
        healthyReplicaCount: 0,
        unhealthyReplicaCount: 1,
        issues: [],
        issueCountsByKind: { [ProbeReplicaIssueKind.PlaywrightNotReady]: 1 },
      },
    },
  ],
  totalReplicaCount: 1,
  unhealthyReplicaCount: 1,
  issueCountsByKind: { [ProbeReplicaIssueKind.PlaywrightNotReady]: 1 },
};

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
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
      latest: "18.4.2",
      isUpdateAvailable: true,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    postgresHealth: {
      totalConnections: 95,
      maxConnections: 100,
      // A disk of its own, 92% full (#12766).
      disk: {
        sizeBytes: 100 * 1000 ** 3,
        source: PostgresVolumeSource.External,
        databasesBytes: 85 * 1000 ** 3,
        walBytes: 7 * 1000 ** 3,
      },
    },
    // OneUptime's own pool was full as the check began and ended (#12767).
    postgresPool: {
      max: 50,
      total: 50,
      idle: 0,
      isFullAtStart: true,
      isFullAtEnd: true,
      waitedInMs: 2000,
    },
    sharedVisitorAddresses: [{ address: "10.0.0.1", people: 6 }],
    runtimeConfig: {
      isTlsVerifyDisabled: false,
      // PostgreSQL's certificate not checked (#12856).
      isDatabaseTlsUnverified: true,
      isEncryptionSecretShipped: true,
      isDevelopment: false,
      invalidEnvVars: ["POSTGRES_PORT"],
      isTelemetryFireAndForget: true,
    },
    globalProbesBehind: [
      { id: "probe-one", name: "Probe-1", since: EARLIER },
      {
        id: "probe-two",
        name: "Probe-2",
        since: EARLIER,
        work: ProbeBehindWork.DevicePolls,
      },
    ],
    // PostgreSQL 15, read once its end of life is near (#12893).
    datastoreVersions: { postgres: "15.10", readOn: "2027-06-01" },
    // A keypad press refused, and SMS that got no status since (#12940).
    twilioCallbacks: {
      kinds: [
        {
          kind: TwilioCallbackKey.Keypad,
          refused: 1,
          lastRefusedAt: "2026-11-10T08:00:00.000Z",
          lastRefusalReason: "It carries no X-Twilio-Signature header.",
          lastAcceptedAt: null,
        },
      ],
      unanswered: {
        sms: 12,
        calls: 0,
        newestUnansweredAt: "2026-11-10T09:00:00.000Z",
        newestAnsweredAt: null,
      },
      isOnCallCallsInUse: true,
      readAt: EARLIER,
    },
    probeFleetDiagnostics: WITHOUT_A_BROWSER,
    ...overrides,
  };
}

/*
 * The findings whose fix differs by install, each by its id: a migration
 * that failed, and then one still running, on a server whose chart runs
 * them in its migrate Job (#12889), and ClickHouse's disk nearly full
 * (#12783, #12845).
 */
function fixesOn(
  installKind: ServerInstallKind | undefined,
): Record<string, string | null> {
  const fixes: Record<string, string | null> = {};

  for (const migrations of [
    {
      pending: 2,
      failure: { name: "AddColumns1809110968240", reason: "x", at: EARLIER },
    },
    { pending: 1, failure: null },
  ]) {
    for (const finding of InstallationHealthUtil.evaluate(
      facts({
        installKind: installKind,
        migrations: migrations,
        migrateJob: { release: "ou", namespace: "oneuptime" },
        clickhouseDisks: [
          { name: "default", freeInBytes: 5e9, totalInBytes: 100e9 },
        ],
      }),
    )) {
      fixes[finding.id] = finding.fixSentence;
    }
  }

  /*
   * And those of a certificate authority of your own (#12974): TLS
   * verification turned off, one that expired, a file the server could not
   * read, and a certificate a TLS-inspecting proxy showed.
   */
  for (const overrides of [
    {
      runtimeConfig: {
        isTlsVerifyDisabled: true,
        trustedCaCertificates: {
          certificates: [
            {
              subject: "CN=Example Corp Root CA",
              expiresAt: EARLIER,
              daysUntilExpiry: -3,
              fingerprint: "AB:CD:EF",
            },
          ],
        },
      },
      networkCheck: {
        checkedAt: EARLIER,
        resolvers: ["127.0.0.11"],
        hosts: [
          {
            service: NetworkCheckService.Slack,
            host: "slack.com",
            port: 443,
            isTls: true,
            outcome: NetworkCheckOutcome.TlsFailed,
            usesProxy: true,
            via: "proxy.corp.example:3128",
            latencyMs: null,
            addresses: [],
            issuer: "Corp Inspection CA",
            error: "SELF_SIGNED_CERT_IN_CHAIN",
          },
        ],
      },
    },
    {
      runtimeConfig: {
        trustedCaCertificates: {
          certificates: [],
          problem: "unreadable",
          reason: "ENOENT",
        },
      },
    },
  ]) {
    for (const finding of InstallationHealthUtil.evaluate(
      facts({ installKind: installKind, ...overrides }),
    )) {
      fixes[finding.id] = finding.fixSentence;
    }
  }

  // And the one only the server itself finds: no facts here bring it up (#16933).
  fixes[InstallationHealthFindingId.EarlierReleaseJobsNotRead] =
    InstallationHealthUtil.getFix(
      InstallationHealthFindingId.EarlierReleaseJobsNotRead,
      installKind,
    );

  return fixes;
}

// A finding's fixes of an install's own, read as getInstallKindWords reads them.
function fixOnOf(
  id: InstallationHealthFindingId,
): Readonly<Partial<Record<ServerInstallKind, string>>> {
  return INSTALLATION_HEALTH_WORDS[id].fixOn || {};
}

/*
 * The findings with a fix for Docker Compose and one for Kubernetes
 * (#12793). One with words for the standalone quickstart only (#13059) is
 * not: every other install reads its words for both.
 */
const CONVERTED: Array<InstallationHealthFindingId> = (
  Object.keys(INSTALLATION_HEALTH_WORDS) as Array<InstallationHealthFindingId>
).filter((id: InstallationHealthFindingId): boolean => {
  const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
    fixOnOf(id);

  return Boolean(
    fixOn[ServerInstallKind.DockerCompose] &&
      fixOn[ServerInstallKind.Kubernetes],
  );
});

/*
 * The values a finding gives on one install only, for the commands its fix
 * names there: the migrate Job's release, namespace and chart version, on
 * Kubernetes (#12889).
 */
function valuesOnlyOn(
  id: InstallationHealthFindingId,
  installKind: ServerInstallKind,
): Array<string> {
  const isMigration: boolean =
    id === InstallationHealthFindingId.MigrationFailed ||
    id === InstallationHealthFindingId.MigrationsPending;

  if (!isMigration || installKind !== ServerInstallKind.Kubernetes) {
    return [];
  }

  return Object.keys(
    getMigrationFixOn({
      installKind: installKind,
      migrateJob: { release: null, namespace: null },
      version: "",
    }).values,
  );
}

function readLocale(language: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(ADMIN_LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;
}

describe("the words of one install", () => {
  const byInstallKind: InstallKindWords = {
    [ServerInstallKind.DockerCompose]: "compose",
    [ServerInstallKind.Kubernetes]: "kubernetes",
  };

  test("each install reads its own; one that cannot tell, or was not told, reads the words for both", () => {
    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.DockerCompose,
        both: "both",
        byInstallKind,
      }),
    ).toBe("compose");
    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.Kubernetes,
        both: "both",
        byInstallKind,
      }),
    ).toBe("kubernetes");

    for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
      expect(
        getInstallKindWords({ installKind, both: "both", byInstallKind }),
      ).toBe("both");
    }

    // Words that do not differ by install are the same everywhere.
    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.Kubernetes,
        both: "both",
      }),
    ).toBe("both");
  });

  test("the standalone quickstart reads its own where it has them, else the words for both, and no other install reads them", () => {
    const withQuickstart: InstallKindWords = {
      ...byInstallKind,
      [ServerInstallKind.DockerComposeQuickstart]: "quickstart",
    };

    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.DockerComposeQuickstart,
        both: "both",
        byInstallKind: withQuickstart,
      }),
    ).toBe("quickstart");
    // Words with none of its own: it has neither npm run nor Helm, so both, each named.
    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.DockerComposeQuickstart,
        both: "both",
        byInstallKind,
      }),
    ).toBe("both");
    expect(
      getInstallKindWords({
        installKind: ServerInstallKind.DockerCompose,
        both: "both",
        byInstallKind: withQuickstart,
      }),
    ).toBe("compose");

    for (const installKind of [ServerInstallKind.Unknown, undefined, null]) {
      expect(
        getInstallKindWords({
          installKind,
          both: "both",
          byInstallKind: withQuickstart,
        }),
      ).toBe("both");
    }
  });

  test("an install kind read back is one of the three, or none", () => {
    expect(readServerInstallKind("kubernetes")).toBe(
      ServerInstallKind.Kubernetes,
    );
    expect(readServerInstallKind("docker-compose")).toBe(
      ServerInstallKind.DockerCompose,
    );
    expect(readServerInstallKind("unknown")).toBe(ServerInstallKind.Unknown);

    for (const value of ["", "helm", "Kubernetes", null, undefined, 1, {}]) {
      expect(readServerInstallKind(value)).toBe(undefined);
    }
  });
});

describe("OneUptime Health's fixes", () => {
  test("the findings the issue names have a fix for each install", () => {
    expect(CONVERTED.sort()).toEqual(
      [
        InstallationHealthFindingId.PostgresConnections,
        // #12767: DATABASE_MAX_OPEN_CONNECTIONS, or deployment.databaseMaxOpenConnections.
        InstallationHealthFindingId.PostgresPoolExhausted,
        InstallationHealthFindingId.GlobalProbeBehind,
        InstallationHealthFindingId.GlobalProbeDevicesBehind,
        InstallationHealthFindingId.SharedVisitorAddresses,
        InstallationHealthFindingId.ShippedEncryptionSecret,
        // #12928's telemetry writes setting: config.env, or the Helm value.
        InstallationHealthFindingId.TelemetryFireAndForget,
        InstallationHealthFindingId.InvalidEnvironmentConfig,
        InstallationHealthFindingId.UpdateAvailable,
        // #12889: the migrate Job on Kubernetes, a restart on Docker Compose.
        InstallationHealthFindingId.MigrationFailed,
        InstallationHealthFindingId.MigrationsPending,
        // #12893: npm run upgrade-postgres, or the chart's CloudNativePG.
        InstallationHealthFindingId.DatastoreVersionEndOfLife,
        /*
         * #12974: the one setting that trusts a certificate authority,
         * TRUSTED_CA_CERTIFICATES_FILE or ssl.trustedCaBundle.
         */
        InstallationHealthFindingId.NetworkTlsFailed,
        InstallationHealthFindingId.InsecureTlsBypass,
        InstallationHealthFindingId.TrustedCaCertificatesUnreadable,
        InstallationHealthFindingId.TrustedCaCertificateExpiry,
        // #12856: externalPostgres.ssl.verify, or DATABASE_SSL_REJECT_UNAUTHORIZED.
        InstallationHealthFindingId.DatabaseTlsUnverified,
        // #12940: HOST and HTTP_PROTOCOL in config.env, or the Helm values.
        InstallationHealthFindingId.TwilioCallbacksRefused,
        InstallationHealthFindingId.TwilioCallbacksNotReaching,
        // #12766: the server's disk on Docker Compose, the volume's Helm value.
        InstallationHealthFindingId.PostgresDisk,
        // #16934: the browser-runner service, or the probe pod's sidecar.
        InstallationHealthFindingId.ProbePlaywrightUnavailable,
        // #16933: VALKEY_HOST in config.env; the chart names it, and removes the queue Valkey.
        InstallationHealthFindingId.EarlierReleaseJobsNotRead,
      ].sort(),
    );
  });

  test.each(CONVERTED)(
    "%s: each install's fix has the placeholders of the one for both, and names its own install's steps only",
    (id: InstallationHealthFindingId) => {
      const words: { fix: string; fixOn?: InstallKindWords } =
        INSTALLATION_HEALTH_WORDS[id];
      const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
        fixOnOf(id);
      const compose: string = fixOn[ServerInstallKind.DockerCompose]!;
      const kubernetes: string = fixOn[ServerInstallKind.Kubernetes]!;

      for (const [installKind, fix] of [
        [ServerInstallKind.DockerCompose, compose],
        [ServerInstallKind.Kubernetes, kubernetes],
      ] as Array<[ServerInstallKind, string]>) {
        expect(getTemplatePlaceholders(fix).sort()).toEqual(
          [
            ...getTemplatePlaceholders(words.fix),
            ...valuesOnlyOn(id, installKind),
          ].sort(),
        );
      }

      expect({ id, compose: KUBERNETES_ONLY.exec(compose)?.[0] }).toEqual({
        id,
        compose: undefined,
      });
      expect({ id, kubernetes: COMPOSE_ONLY.exec(kubernetes)?.[0] }).toEqual({
        id,
        kubernetes: undefined,
      });
    },
  );

  test("on Docker Compose, no fix names a Helm value or kubectl", () => {
    const fixes: Record<string, string | null> = fixesOn(
      ServerInstallKind.DockerCompose,
    );

    expect(Object.keys(fixes).length).toBeGreaterThanOrEqual(CONVERTED.length);

    for (const [id, fix] of Object.entries(fixes)) {
      expect({ id, helm: HELM_OR_KUBECTL.test(fix || "") }).toEqual({
        id,
        helm: false,
      });
    }

    expect(fixes[InstallationHealthFindingId.UpdateAvailable]).toBe(
      "Back up, then update with npm run update.",
    );
    expect(fixes[InstallationHealthFindingId.PostgresConnections]).toContain(
      "pgbouncer profile",
    );
    expect(
      fixes[InstallationHealthFindingId.ShippedEncryptionSecret],
    ).toContain("ENCRYPTION_SECRET in config.env");
  });

  test("on Kubernetes, no fix names config.env or npm run", () => {
    const fixes: Record<string, string | null> = fixesOn(
      ServerInstallKind.Kubernetes,
    );

    for (const [id, fix] of Object.entries(fixes)) {
      expect({ id, compose: COMPOSE_ONLY.test(fix || "") }).toEqual({
        id,
        compose: false,
      });
    }

    expect(fixes[InstallationHealthFindingId.UpdateAvailable]).toContain(
      "helm upgrade",
    );
    // The chart sets trustedProxyHops: the address is kept on the way in (#12792).
    expect(fixes[InstallationHealthFindingId.SharedVisitorAddresses]).toContain(
      "nginx.service.externalTrafficPolicy: Local in your Helm values",
    );
    expect(
      fixes[`${InstallationHealthFindingId.GlobalProbeBehind}-probe-one`],
    ).toBe(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise its monitoringWorkers in the Helm values.",
    );
  });

  test("a server that cannot tell, or a reader that was not told, says what it always said", () => {
    const unknown: Record<string, string | null> = fixesOn(
      ServerInstallKind.Unknown,
    );

    expect(fixesOn(undefined)).toEqual(unknown);
    expect(unknown[InstallationHealthFindingId.UpdateAvailable]).toBe(
      "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
    );

    for (const id of CONVERTED) {
      expect(InstallationHealthUtil.getFix(id, ServerInstallKind.Unknown)).toBe(
        INSTALLATION_HEALTH_WORDS[id].fix,
      );
    }
  });

  /*
   * The standalone quickstart (compose.quickstart.yml, #12818) has neither
   * npm run update nor Helm. Its update downloads the file again, which
   * carries each release's settings, then pulls the images and starts
   * them: the Docker Compose guide's "Update the quickstart".
   */
  test("on the standalone quickstart, the update names the quickstart's own steps, and neither npm run nor Helm", () => {
    const words: { fix: string; fixOn?: InstallKindWords } =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.UpdateAvailable];
    // Read as getInstallKindWords reads them: the quickstart's, where they are.
    const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      words.fixOn!;
    const quickstart: string | undefined =
      fixOn[ServerInstallKind.DockerComposeQuickstart];
    const fix: string | null = fixesOn(
      ServerInstallKind.DockerComposeQuickstart,
    )[InstallationHealthFindingId.UpdateAvailable] as string | null;

    expect(fix).toBe(
      "Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d.",
    );
    expect(fix).toBe(quickstart);
    expect(fix).not.toMatch(COMPOSE_ONLY);
    expect(fix).not.toMatch(HELM_OR_KUBECTL);
    expect(getTemplatePlaceholders(quickstart!).sort()).toEqual(
      getTemplatePlaceholders(words.fix).sort(),
    );

    // The steps the guide gives, each named.
    const guide: string = fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );
    const update: string =
      guide.split("\n### Update the quickstart\n")[1]?.split("\n### ")[0] || "";

    for (const step of [
      "compose.quickstart.yml",
      "compose.quickstart.seccomp.json",
      "docker compose -f compose.quickstart.yml pull",
      "docker compose -f compose.quickstart.yml up -d",
    ]) {
      expect({ step, inGuide: update.includes(step) }).toEqual({
        step,
        inGuide: true,
      });
      expect({ step, inFix: fix!.includes(step) }).toEqual({
        step,
        inFix: true,
      });
    }

    // The full install, and a server that cannot tell, read theirs as before.
    expect(
      InstallationHealthUtil.getFix(
        InstallationHealthFindingId.UpdateAvailable,
        ServerInstallKind.DockerCompose,
      ),
    ).toBe("Back up, then update with npm run update.");
    expect(
      InstallationHealthUtil.getFix(
        InstallationHealthFindingId.UpdateAvailable,
        ServerInstallKind.Unknown,
      ),
    ).toBe(words.fix);
  });

  test("on the standalone quickstart, the update links the quickstart's own update section, which the upgrading guide does not cover", () => {
    expect(
      InstallationHealthUtil.getGuide(
        InstallationHealthFindingId.UpdateAvailable,
        ServerInstallKind.DockerComposeQuickstart,
      ),
    ).toBe("/docs/installation/docker-compose#update-the-quickstart");

    // The full install, Kubernetes and a server that cannot tell read the upgrading guide, as before.
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      ServerInstallKind.Unknown,
    ]) {
      expect({
        installKind,
        guide: InstallationHealthUtil.getGuide(
          InstallationHealthFindingId.UpdateAvailable,
          installKind,
        ),
      }).toEqual({ installKind, guide: "/docs/installation/upgrading" });
    }

    // The section is there, under that heading, and names the quickstart's file.
    const guide: string = fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );

    expect(guide).toContain("\n### Update the quickstart\n");
    expect(
      guide.split("\n### Update the quickstart\n")[1]?.split("\n### ")[0],
    ).toContain("compose.quickstart.yml");
  });

  test("the answer says which install its fixes are worded for, and reads back", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({ installKind: ServerInstallKind.Kubernetes }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    expect(answer.installKind).toBe(ServerInstallKind.Kubernetes);

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.installKind).toBe(ServerInstallKind.Kubernetes);
    expect(
      read!.findings.find((finding: InstallationHealthFinding): boolean => {
        return finding.id === InstallationHealthFindingId.UpdateAvailable;
      })!.fix,
    ).toBe("Back up, then update with helm repo update and helm upgrade.");
    expect(
      InstallationHealthUtil.parseAnswer({ ...answer, installKind: "helm" })!
        .installKind,
    ).toBe(undefined);
  });

  test("npm run doctor prints the fix the server worded for its install", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({ installKind: ServerInstallKind.DockerCompose }),
      addressProof: null,
      checkedAt: EARLIER,
    });
    const printed: Array<{ message: string; fix: string | null }> =
      doctor.serverFindings(
        { status: 200, json: JSON.parse(JSON.stringify(answer)) },
        "https://oneuptime.example.com",
      );

    expect(printed.length).toBeGreaterThan(0);

    for (const line of printed) {
      expect(line.fix || "").not.toMatch(/Helm|helm |kubectl/);
    }

    expect(
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("Version:");
      })!.fix,
    ).toContain("Back up, then update with npm run update.");
  });

  test("every admin locale has each install's fix, with its placeholders", () => {
    // Both installs' fixes, and the standalone quickstart's own (#13059).
    const worded: Array<InstallationHealthFindingId> = (
      Object.keys(
        INSTALLATION_HEALTH_WORDS,
      ) as Array<InstallationHealthFindingId>
    ).filter((id: InstallationHealthFindingId): boolean => {
      return Boolean(INSTALLATION_HEALTH_WORDS[id].fixOn);
    });

    expect(worded.length).toBeGreaterThan(CONVERTED.length);

    for (const language of ["en", "de", "fa", "ja", "ar", "zh-CN"]) {
      const locale: Record<string, unknown> = readLocale(language);

      for (const id of worded) {
        for (const fix of Object.values(INSTALLATION_HEALTH_WORDS[id].fixOn!)) {
          expect({ language, fix, has: typeof locale[fix] }).toEqual({
            language,
            fix,
            has: "string",
          });
          expect(getTemplatePlaceholders(String(locale[fix])).sort()).toEqual(
            getTemplatePlaceholders(fix).sort(),
          );
        }
      }
    }
  });
});

/*
 * THE STANDALONE QUICKSTART'S OWN FIXES (compose.quickstart.yml, #13059).
 *
 * The quickstart has no config.env, no npm run, no Compose profile and no
 * Helm chart: its settings are in the .env beside compose.quickstart.yml,
 * and docker compose -f compose.quickstart.yml up -d applies them. Each fix
 * it can show whose words for both name another install's steps says its
 * own, with the same placeholders; Docker Compose, Kubernetes and a server
 * that cannot tell read what they read before.
 */
const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

/*
 * What none of the quickstart's own fixes names: another install's files,
 * commands and settings, a docker compose without its file, and a Helm
 * value (a camelCase word, a dotted path). A .env, .yml, .json, .tar or
 * .dump file is the quickstart's.
 */
const NOT_ON_THE_QUICKSTART: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b)[a-z][A-Za-z]*/;

// The catalogue's findings whose fix for the quickstart is its own.
const QUICKSTART_WORDED: Array<InstallationHealthFindingId> = [
  InstallationHealthFindingId.PostgresConnections,
  InstallationHealthFindingId.GlobalProbeBehind,
  InstallationHealthFindingId.GlobalProbeDevicesBehind,
  InstallationHealthFindingId.SharedVisitorAddresses,
  InstallationHealthFindingId.ShippedEncryptionSecret,
  InstallationHealthFindingId.TelemetryFireAndForget,
  InstallationHealthFindingId.InvalidEnvironmentConfig,
  InstallationHealthFindingId.MigrationFailed,
  InstallationHealthFindingId.MigrationsPending,
  InstallationHealthFindingId.DatastoreVersionEndOfLife,
  InstallationHealthFindingId.NetworkTlsFailed,
  InstallationHealthFindingId.InsecureTlsBypass,
  InstallationHealthFindingId.TrustedCaCertificatesUnreadable,
  InstallationHealthFindingId.TrustedCaCertificateExpiry,
  InstallationHealthFindingId.DatabaseTlsUnverified,
  InstallationHealthFindingId.TwilioCallbacksRefused,
  InstallationHealthFindingId.TwilioCallbacksNotReaching,
  InstallationHealthFindingId.ProbePlaywrightUnavailable,
  InstallationHealthFindingId.EarlierReleaseJobsNotRead,
  // Words for the quickstart alone: every other install reads those for both.
  InstallationHealthFindingId.UpgradeStuck,
  InstallationHealthFindingId.StartupMigrationFailed,
  InstallationHealthFindingId.DatabaseNewerThanApp,
  InstallationHealthFindingId.ClickhouseDisk,
  InstallationHealthFindingId.SelfHeartbeatNotTaken,
  InstallationHealthFindingId.TelemetryRefusedAll,
  // TELEMETRY_FANIN_MAX_PENDING_BYTES in .env beside compose.quickstart.yml (#15526).
  InstallationHealthFindingId.TelemetryRefusedBuffer,
  InstallationHealthFindingId.AddressMismatch,
  InstallationHealthFindingId.ShippedProbeKey,
  InstallationHealthFindingId.ShippedClusterKey,
  InstallationHealthFindingId.ShippedDatastorePassword,
  InstallationHealthFindingId.InboundEmailSecretMissing,
  InstallationHealthFindingId.EncryptionSecretMismatch,
  InstallationHealthFindingId.WorkspaceAppFailing,
];

// A sentence as it is read, each placeholder filled: {{openedAt}} is camelCase, no value is.
function filled(sentence: string): string {
  const values: Record<string, string> = {};

  for (const placeholder of getTemplatePlaceholders(sentence)) {
    values[placeholder] = "VALUE";
  }

  return fillTemplate(sentence, values);
}

// The quickstart's own words, read as getInstallKindWords reads them.
function quickstartOf(words: InstallKindWords | undefined): string | undefined {
  const byInstallKind: Readonly<Partial<Record<ServerInstallKind, string>>> =
    words || {};

  return byInstallKind[QUICKSTART];
}

/*
 * One of the quickstart's own sentences: not the words for both, naming
 * compose.quickstart.yml and nothing the quickstart does not have, with the
 * placeholders of the words for both.
 */
function expectQuickstartWords(sentence: {
  name: string;
  quickstart: string | undefined;
  both: string;
}): void {
  const quickstart: string = sentence.quickstart || "";

  expect({
    name: sentence.name,
    isOwn: quickstart.length > 0 && quickstart !== sentence.both,
    forbidden: NOT_ON_THE_QUICKSTART.exec(filled(quickstart))?.[0],
    namesItsFile: quickstart.includes("compose.quickstart.yml"),
    placeholders: getTemplatePlaceholders(quickstart).sort(),
  }).toEqual({
    name: sentence.name,
    isOwn: true,
    forbidden: undefined,
    namesItsFile: true,
    placeholders: getTemplatePlaceholders(sentence.both).sort(),
  });
}

// A server with nothing wrong, but what is given.
function quiet(
  overrides: Partial<InstallationHealthFacts> = {},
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
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

// The findings whose id is, or starts with, one of these.
function findingsOf(
  findings: Array<InstallationHealthFinding>,
  ids: ReadonlyArray<string>,
): Array<InstallationHealthFinding> {
  return findings.filter((finding: InstallationHealthFinding): boolean => {
    return ids.some((id: string): boolean => {
      return finding.id === id || finding.id.startsWith(`${id}-`);
    });
  });
}

// The one finding whose id is, or starts with, this one.
function findingOn(
  facts: InstallationHealthFacts,
  id: string,
): InstallationHealthFinding {
  const found: Array<InstallationHealthFinding> = findingsOf(
    InstallationHealthUtil.evaluate(facts),
    [id],
  );

  expect({ id, found: found.length }).toEqual({ id, found: 1 });

  return found[0]!;
}

// Every install but the quickstart, and a reader that was not told.
const NOT_QUICKSTART: Array<ServerInstallKind | undefined> = [
  ServerInstallKind.DockerCompose,
  ServerInstallKind.Kubernetes,
  ServerInstallKind.Unknown,
  undefined,
];

describe("OneUptime Health on the standalone quickstart (#13059)", () => {
  test.each(QUICKSTART_WORDED)(
    "%s: the quickstart reads its own fix, and every other install what it read before",
    (id: InstallationHealthFindingId) => {
      const fix: string = INSTALLATION_HEALTH_WORDS[id].fix;
      const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
        fixOnOf(id);

      expect(InstallationHealthUtil.getFix(id, QUICKSTART)).toBe(
        fixOn[QUICKSTART],
      );
      expectQuickstartWords({
        name: id,
        quickstart: InstallationHealthUtil.getFix(id, QUICKSTART),
        both: fix,
      });

      // Each other install its own, where it has them, or the words for both.
      expect(
        InstallationHealthUtil.getFix(id, ServerInstallKind.DockerCompose),
      ).toBe(fixOn[ServerInstallKind.DockerCompose] || fix);
      expect(
        InstallationHealthUtil.getFix(id, ServerInstallKind.Kubernetes),
      ).toBe(fixOn[ServerInstallKind.Kubernetes] || fix);
      expect(InstallationHealthUtil.getFix(id, ServerInstallKind.Unknown)).toBe(
        fix,
      );
      expect(InstallationHealthUtil.getFix(id, undefined)).toBe(fix);

      for (const installKind of NOT_QUICKSTART) {
        expect(
          InstallationHealthUtil.getFix(id, installKind).includes(
            "compose.quickstart.yml",
          ),
        ).toBe(false);
      }
    },
  );

  test("valkey-restarted: every install reads the one fix, as there is nothing to run on any", () => {
    const id: InstallationHealthFindingId =
      InstallationHealthFindingId.ValkeyRestarted;

    for (const installKind of [QUICKSTART, ...NOT_QUICKSTART]) {
      const fix: string = InstallationHealthUtil.getFix(id, installKind);

      expect(fix).toBe(INSTALLATION_HEALTH_WORDS[id].fix);
      expect(fix).not.toMatch(/compose\.quickstart\.yml|npm |helm |kubectl /);
    }
  });

  test("the catalogue's fixes from the queues', processes', global probes' and proxy's modules read their quickstart words there", () => {
    const roleMissing: Readonly<Partial<Record<ServerInstallKind, string>>> =
      PROCESS_ROLE_MISSING_FIX_ON;
    const fromModules: Array<
      [InstallationHealthFindingId, string | undefined]
    > = [
      [
        InstallationHealthFindingId.NoQueueWorkers,
        INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.quickstart,
      ],
      [InstallationHealthFindingId.ProcessRoleMissing, roleMissing[QUICKSTART]],
      [
        InstallationHealthFindingId.ProcessMixedVersions,
        PROCESS_MIXED_VERSIONS_FIXES.quickstart,
      ],
      [
        InstallationHealthFindingId.ProcessSettingsDiffer,
        PROCESS_SETTINGS_DIFFER_FIXES.quickstart,
      ],
      [
        InstallationHealthFindingId.GlobalProbeRelease,
        GLOBAL_PROBE_RELEASE_FIXES.quickstart,
      ],
      [
        InstallationHealthFindingId.ProxyBlocksGrpc,
        PROXY_FIXES_ON_QUICKSTART[ProxyFixKind.Grpc]?.any,
      ],
    ];

    for (const [id, quickstart] of fromModules) {
      const fix: string = INSTALLATION_HEALTH_WORDS[id].fix;

      expect({
        id,
        fix: InstallationHealthUtil.getFix(id, QUICKSTART),
      }).toEqual({ id, fix: quickstart });
      expect({
        id,
        isOwn: Boolean(quickstart) && quickstart !== fix,
        placeholders: getTemplatePlaceholders(quickstart || "").sort(),
      }).toEqual({
        id,
        isOwn: true,
        placeholders: getTemplatePlaceholders(fix).sort(),
      });

      for (const installKind of NOT_QUICKSTART) {
        expect({
          id,
          installKind,
          fix: InstallationHealthUtil.getFix(id, installKind),
        }).toEqual({ id, installKind, fix });
      }
    }
  });

  test("each of its own sentences a finding chooses beside the catalogue names its steps only, with the placeholders of the words for both", () => {
    const sentences: Array<{
      name: string;
      quickstart: string | undefined;
      both: string;
    }> = [
      {
        name: "ClickHouse refuses OneUptime's password",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
        ),
        both: INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
      },
      {
        name: "whoever watches the heartbeat requires a secret",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON,
        ),
        both: INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
      },
      {
        name: "the Admin Dashboard opened at another address",
        quickstart:
          INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart,
        both: INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.AddressMismatch
        ].fix,
      },
      {
        name: "ClickHouse's disk",
        quickstart:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart,
        both: INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseDisk
        ].fix,
      },
      {
        name: "a datastore's end of life",
        quickstart:
          DATASTORE_VERSION_WORDS.endOfLife.fixOnDockerComposeQuickstart,
        both: DATASTORE_VERSION_WORDS.endOfLife.fix,
      },
      {
        name: "a Valkey with no memory limit",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fixOn,
        ),
        both: INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fix,
      },
      {
        name: "the global Runner the install runs",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON,
        ),
        both: INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
      },
      {
        name: "probe-1 behind on its monitors",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.monitorChecks,
        ),
        both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
      },
      {
        name: "probe-1 behind on its devices",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePolls,
        ),
        both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls,
      },
      {
        name: "probe-1 behind on its devices, sized for its one copy",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePollsOneCopy,
        ),
        both: INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
      },
      {
        name: "a probe behind on its devices, sized for its one copy",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.oneCopy,
        ),
        both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
      },
      {
        name: "a probe behind on its devices, sized for more copies",
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.copies,
        ),
        both: INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies,
      },
    ];

    // Your own certificate at HOST, in each state with words of its own.
    for (const state of Object.keys(
      INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS,
    ) as Array<ServedCertificateState>) {
      const own: { fix: string; fixOn?: InstallKindWords | undefined } =
        INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS[state]!;

      sentences.push({
        name: `your own certificate, ${state}`,
        quickstart: quickstartOf(own.fixOn),
        both: own.fix,
      });
    }

    // A Slack or Teams app's problem whose fix names another install's settings.
    for (const problem of Object.keys(
      INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON,
    ) as Array<WorkspaceAppProblem>) {
      sentences.push({
        name: `a workspace app's ${problem}`,
        quickstart: quickstartOf(
          INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[problem],
        ),
        both: WORKSPACE_APP_PROBLEM_WORDS[problem].fix,
      });
    }

    expect(sentences).toHaveLength(11 + 4 + 10);

    for (const sentence of sentences) {
      expectQuickstartWords(sentence);
    }

    // The other problems' fixes hold on the quickstart as they are.
    for (const problem of Object.values(WorkspaceAppProblem)) {
      if (INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[problem]) {
        continue;
      }

      expect({
        problem,
        forbidden: NOT_ON_THE_QUICKSTART.exec(
          filled(WORKSPACE_APP_PROBLEM_WORDS[problem].fix),
        )?.[0],
      }).toEqual({ problem, forbidden: undefined });
    }
  });

  /*
   * What the quickstart can raise, each in its own words there: the base
   * facts above, and the findings the quickstart has words of its own for.
   */
  function scenario(
    installKind: ServerInstallKind | undefined,
    overrides: Partial<InstallationHealthFacts>,
  ): Array<InstallationHealthFinding> {
    const runtimeConfig: InstallationHealthFacts["runtimeConfig"] = {
      ...facts().runtimeConfig,
      isRegisterProbeKeyShipped: true,
      isClusterKeyShipped: true,
      shippedDatastorePasswords: ["DATABASE_PASSWORD", "CLICKHOUSE_PASSWORD"],
      isInboundEmailSecretMissing: true,
      encryptionKeyCheck: "mismatch",
      ...overrides.runtimeConfig,
    };

    return InstallationHealthUtil.evaluate(
      facts({
        installKind: installKind,
        clickhouseDisks: [
          { name: "default", freeInBytes: 5e9, totalInBytes: 100e9 },
        ],
        startupMigrationFailures: [
          {
            migrationName: "AddMonitorIndexes",
            errorMessage: "relation already exists",
            attemptedAt: EARLIER,
          },
        ],
        selfHeartbeat: {
          host: "heartbeat.example.com",
          lastAttempt: { at: EARLIER, statusCode: 404, error: null },
        },
        addressMismatch: {
          openedAt: "https://status.example.com",
          host: "localhost",
          httpProtocol: "http",
          linksAt: "http://localhost",
          openedHost: "status.example.com",
          openedProtocol: "https",
          installKind: installKind,
        },
        ...overrides,
        runtimeConfig: runtimeConfig,
      }),
    );
  }

  // The base facts' TLS, as fixesOn gives them, and a database ahead of this version.
  const SCENARIOS: Array<Partial<InstallationHealthFacts>> = [
    {
      migrations: {
        pending: 2,
        failure: { name: "AddColumns1809110968240", reason: "x", at: EARLIER },
        ahead: { count: 3, migratedBy: null },
      },
      runtimeConfig: {
        isTlsVerifyDisabled: true,
        trustedCaCertificates: {
          certificates: [
            {
              subject: "CN=Example Corp Root CA",
              expiresAt: EARLIER,
              daysUntilExpiry: -3,
              fingerprint: "AB:CD:EF",
            },
          ],
        },
      },
      networkCheck: {
        checkedAt: EARLIER,
        resolvers: ["127.0.0.11"],
        hosts: [
          {
            service: NetworkCheckService.Slack,
            host: "slack.com",
            port: 443,
            isTls: true,
            outcome: NetworkCheckOutcome.TlsFailed,
            usesProxy: false,
            via: null,
            latencyMs: null,
            addresses: [],
            issuer: "Corp Inspection CA",
            error: "SELF_SIGNED_CERT_IN_CHAIN",
          },
        ],
      },
    },
    {
      migrations: { pending: 1, failure: null },
      runtimeConfig: {
        trustedCaCertificates: {
          certificates: [],
          problem: "unreadable",
          reason: "ENOENT",
        },
      },
    },
  ];

  // The findings of the catalogue's ids above that the scenarios raise.
  function scenarioFindings(
    installKind: ServerInstallKind | undefined,
  ): Array<InstallationHealthFinding> {
    return SCENARIOS.flatMap(
      (
        overrides: Partial<InstallationHealthFacts>,
      ): Array<InstallationHealthFinding> => {
        return findingsOf(scenario(installKind, overrides), QUICKSTART_WORDED);
      },
    );
  }

  test("every finding with words of its own there, as raised, names the quickstart's steps only", () => {
    const findings: Array<InstallationHealthFinding> =
      scenarioFindings(QUICKSTART);
    const raised: Set<string> = new Set(
      QUICKSTART_WORDED.filter((id: string): boolean => {
        return findingsOf(findings, [id]).length > 0;
      }),
    );

    // Those the scenarios raise: the rest are each module's own tests'.
    expect(Array.from(raised).sort()).toEqual(
      [
        InstallationHealthFindingId.PostgresConnections,
        InstallationHealthFindingId.GlobalProbeBehind,
        InstallationHealthFindingId.GlobalProbeDevicesBehind,
        InstallationHealthFindingId.SharedVisitorAddresses,
        InstallationHealthFindingId.ShippedEncryptionSecret,
        InstallationHealthFindingId.TelemetryFireAndForget,
        InstallationHealthFindingId.InvalidEnvironmentConfig,
        InstallationHealthFindingId.MigrationFailed,
        InstallationHealthFindingId.MigrationsPending,
        InstallationHealthFindingId.DatastoreVersionEndOfLife,
        InstallationHealthFindingId.NetworkTlsFailed,
        InstallationHealthFindingId.InsecureTlsBypass,
        InstallationHealthFindingId.TrustedCaCertificatesUnreadable,
        InstallationHealthFindingId.TrustedCaCertificateExpiry,
        InstallationHealthFindingId.DatabaseTlsUnverified,
        InstallationHealthFindingId.TwilioCallbacksRefused,
        InstallationHealthFindingId.TwilioCallbacksNotReaching,
        InstallationHealthFindingId.ProbePlaywrightUnavailable,
        InstallationHealthFindingId.StartupMigrationFailed,
        InstallationHealthFindingId.DatabaseNewerThanApp,
        InstallationHealthFindingId.ClickhouseDisk,
        InstallationHealthFindingId.SelfHeartbeatNotTaken,
        InstallationHealthFindingId.AddressMismatch,
        InstallationHealthFindingId.ShippedProbeKey,
        InstallationHealthFindingId.ShippedClusterKey,
        InstallationHealthFindingId.ShippedDatastorePassword,
        InstallationHealthFindingId.InboundEmailSecretMissing,
        InstallationHealthFindingId.EncryptionSecretMismatch,
      ].sort(),
    );

    for (const finding of findings) {
      const fix: string = finding.fix || "";

      expect({
        id: finding.id,
        forbidden: NOT_ON_THE_QUICKSTART.exec(filled(fix))?.[0],
        namesItsFile: fix.includes("compose.quickstart.yml"),
      }).toEqual({ id: finding.id, forbidden: undefined, namesItsFile: true });
    }
  });

  test("the same findings on every other install never read the quickstart's words, and a server that cannot tell reads what a reader that was not told does", () => {
    for (const installKind of NOT_QUICKSTART) {
      for (const finding of scenarioFindings(installKind)) {
        expect({
          installKind,
          id: finding.id,
          isQuickstart: (finding.fix || "").includes("compose.quickstart.yml"),
        }).toEqual({ installKind, id: finding.id, isQuickstart: false });
      }
    }

    const fixes: (
      installKind: ServerInstallKind | undefined,
    ) => Array<[string, string | null]> = (
      installKind: ServerInstallKind | undefined,
    ): Array<[string, string | null]> => {
      return scenarioFindings(installKind).map(
        (finding: InstallationHealthFinding): [string, string | null] => {
          return [finding.id, finding.fix];
        },
      );
    };

    expect(fixes(ServerInstallKind.Unknown)).toEqual(fixes(undefined));
  });

  test("a Valkey with no memory limit: VALKEY_MAX_MEMORY in the quickstart's .env, the words for both elsewhere", () => {
    const noLimit: Partial<InstallationHealthFacts> = {
      valkeyHealth: {
        usedMemoryInBytes: 500 * 1024 * 1024,
        maxMemoryInBytes: 0,
        maxMemoryPolicy: "noeviction",
      },
    };

    expect(
      findingOn(
        quiet({ installKind: QUICKSTART, ...noLimit }),
        InstallationHealthFindingId.ValkeyMemory,
      ).fix,
    ).toBe(quickstartOf(INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fixOn));

    for (const installKind of NOT_QUICKSTART) {
      expect(
        findingOn(
          quiet({ installKind: installKind, ...noLimit }),
          InstallationHealthFindingId.ValkeyMemory,
        ).fix,
      ).toBe(INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fix);
    }
  });

  test("ClickHouse's disk, the address the Admin Dashboard was opened at, and your own certificate: each install's own, the quickstart's there", () => {
    const disk: Partial<InstallationHealthFacts> = {
      clickhouseDisks: [
        { name: "default", freeInBytes: 5e9, totalInBytes: 100e9 },
      ],
    };
    const address: (
      installKind: ServerInstallKind | undefined,
    ) => Partial<InstallationHealthFacts> = (
      installKind: ServerInstallKind | undefined,
    ): Partial<InstallationHealthFacts> => {
      return {
        addressMismatch: {
          openedAt: "https://status.example.com",
          host: "localhost",
          httpProtocol: "http",
          linksAt: "http://localhost",
          openedHost: "status.example.com",
          openedProtocol: "https",
          installKind: installKind,
        },
      };
    };
    const certificate: ServedCertificateFact = {
      state: ServedCertificateState.Expired,
      address: "oneuptime.example.com",
      issuer: "Acme CA",
      expiresAt: "2026-11-30T10:00:00.000Z",
      daysUntilExpiry: -4,
      checkedAt: "2026-12-04T10:00:00.000Z",
      isOwnCertificate: true,
    };
    const expired: { fix: string; fixOn?: InstallKindWords | undefined } =
      INSTALLATION_HEALTH_SERVED_OWN_CERTIFICATE_WORDS[
        ServedCertificateState.Expired
      ]!;
    const fixOf: (
      facts: InstallationHealthFacts,
      id: InstallationHealthFindingId,
    ) => string | null = (
      facts: InstallationHealthFacts,
      id: InstallationHealthFindingId,
    ): string | null => {
      return findingOn(facts, id).fix;
    };

    const before: Record<
      string,
      { disk: string; address: string; certificate: string }
    > = {
      [ServerInstallKind.DockerCompose]: {
        disk: INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose,
        address: INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerCompose,
        certificate: expired.fix,
      },
      [ServerInstallKind.Kubernetes]: {
        disk: INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
        address: INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.kubernetes,
        certificate: expired.fix,
      },
      [ServerInstallKind.Unknown]: {
        disk: INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseDisk
        ].fix,
        address:
          INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.AddressMismatch]
            .fix,
        certificate: expired.fix,
      },
      [QUICKSTART]: {
        disk: INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart,
        address:
          INSTALLATION_HEALTH_ADDRESS_MISMATCH_FIX.dockerComposeQuickstart,
        certificate: quickstartOf(expired.fixOn)!,
      },
    };

    for (const installKind of Object.keys(before) as Array<ServerInstallKind>) {
      expect({
        installKind,
        disk: fixOf(
          quiet({ installKind: installKind, ...disk }),
          InstallationHealthFindingId.ClickhouseDisk,
        ),
        address: fixOf(
          quiet(address(installKind)),
          InstallationHealthFindingId.AddressMismatch,
        ),
        certificate: fixOf(
          quiet({ installKind: installKind, servedCertificate: certificate }),
          InstallationHealthFindingId.TlsServedCertificate,
        ),
      }).toEqual({ installKind, ...before[installKind] });
    }
  });

  test("the global Runner the install runs: the quickstart's service, each install's own elsewhere", () => {
    const fixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX_ON;
    const runnerFix: (
      installKind: ServerInstallKind | undefined,
    ) => string | null = (
      installKind: ServerInstallKind | undefined,
    ): string | null => {
      return InstallationHealthUtil.globalRunnerFindings(
        quiet({
          installKind: installKind,
          globalRunners: {
            runners: [
              {
                id: BUNDLED_GLOBAL_RUNNER_ID,
                name: "Global Runner",
                lastAlive: "2026-12-04T11:50:00.000Z",
              },
            ],
            silentBefore: "2026-12-04T11:55:00.000Z",
          },
        }),
      )[0]!.fix;
    };

    expect(runnerFix(QUICKSTART)).toBe(fixOn[QUICKSTART]);
    expect(runnerFix(ServerInstallKind.DockerCompose)).toBe(
      fixOn[ServerInstallKind.DockerCompose],
    );
    expect(runnerFix(ServerInstallKind.Kubernetes)).toBe(
      fixOn[ServerInstallKind.Kubernetes],
    );
    expect(runnerFix(ServerInstallKind.Unknown)).toBe(
      INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
    );
    expect(runnerFix(undefined)).toBe(
      INSTALLATION_HEALTH_BUNDLED_GLOBAL_RUNNER_FIX,
    );
  });

  test("a Slack or Teams app: its settings in the quickstart's .env, and each problem's fix as it was elsewhere", () => {
    const status: WorkspaceAppStatus = {
      app: WorkspaceApp.Slack,
      state: WorkspaceAppState.Failing,
      failures: [
        {
          problem: WorkspaceAppProblem.SettingMissing,
          since: null,
          code: null,
          error: null,
          setting: "SLACK_APP_CLIENT_SECRET",
        },
        {
          problem: WorkspaceAppProblem.SigningSecretRefused,
          since: EARLIER,
          code: null,
          error: null,
          setting: null,
        },
      ],
      lastWorkedAt: null,
      lastCheckedAt: null,
      checkProblem: null,
    };
    // The checklist's Slack and Microsoft Teams check, as the findings read it.
    const serverSetup: ServerSetupChecklistAnswer = {
      checks: [
        {
          id: ServerSetupCheckId.SlackAndMicrosoftTeams,
          workspaceApps: [status],
        },
      ],
    } as unknown as ServerSetupChecklistAnswer;
    const fixes: (
      installKind: ServerInstallKind | undefined,
    ) => Array<string | null> = (
      installKind: ServerInstallKind | undefined,
    ): Array<string | null> => {
      return InstallationHealthUtil.workspaceAppFindings(
        quiet({ installKind: installKind, serverSetup: serverSetup }),
      ).map((finding: InstallationHealthFinding): string | null => {
        return finding.fix;
      });
    };

    expect(fixes(QUICKSTART)).toEqual([
      quickstartOf(
        INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[
          WorkspaceAppProblem.SettingMissing
        ],
      ),
      quickstartOf(
        INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[
          WorkspaceAppProblem.SigningSecretRefused
        ],
      ),
    ]);

    for (const installKind of NOT_QUICKSTART) {
      expect(fixes(installKind)).toEqual([
        WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SettingMissing].fix,
        WORKSPACE_APP_PROBLEM_WORDS[WorkspaceAppProblem.SigningSecretRefused]
          .fix,
      ]);
    }
  });

  /*
   * #13405: a Microsoft Teams app's fix that sets its settings and restarts
   * OneUptime - an app Entra ID cannot find, a sign-in it refuses, Teams'
   * messages for another app ID - names the quickstart's .env and up -d
   * there. No Slack or Teams app's fix tells the quickstart to restart
   * OneUptime without saying how; every other install reads the fix it
   * read before.
   */
  test("on the quickstart, no Slack or Teams app's fix restarts OneUptime without its .env and up -d", () => {
    const fixOn: (
      problem: WorkspaceAppProblem,
      installKind: ServerInstallKind | undefined,
    ) => string = (
      problem: WorkspaceAppProblem,
      installKind: ServerInstallKind | undefined,
    ): string => {
      return getInstallKindWords({
        installKind: installKind,
        both: WORKSPACE_APP_PROBLEM_WORDS[problem].fix,
        byInstallKind: INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[problem],
      });
    };

    const restartsOneUptime: RegExp = /restart OneUptime/i;

    for (const problem of Object.values(WorkspaceAppProblem)) {
      const fix: string = fixOn(problem, QUICKSTART);

      expect({ problem, restarts: restartsOneUptime.test(fix) }).toEqual({
        problem,
        restarts: false,
      });

      if (INSTALLATION_HEALTH_WORKSPACE_APP_FIX_ON[problem]) {
        expect(fix).toContain(".env beside compose.quickstart.yml");
        expect(fix).toContain("docker compose -f compose.quickstart.yml up -d");
      }
    }

    for (const problem of [
      WorkspaceAppProblem.AppNotFound,
      WorkspaceAppProblem.SignInRefused,
      WorkspaceAppProblem.BotAppIdMismatch,
    ]) {
      for (const installKind of NOT_QUICKSTART) {
        expect(fixOn(problem, installKind)).toBe(
          WORKSPACE_APP_PROBLEM_WORDS[problem].fix,
        );
      }
    }
  });

  describe("a global probe that is behind", () => {
    const copies: (count: number) => Array<ProbeDevicePollCopy> = (
      count: number,
    ): Array<ProbeDevicePollCopy> => {
      return Array.from({ length: count }, (): ProbeDevicePollCopy => {
        return { pollsAtOnce: 25, isSaturated: true };
      });
    };
    // One copy that needs only more devices polled at once.
    const ONE_COPY: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 400,
        pollsDuePerMinute: 80,
        pollsPerMinute: 30,
        copies: copies(1),
      });
    // Five copies that need more of them.
    const FIVE_COPIES: ProbeDevicePollCapacity =
      ProbeDevicePollCapacityUtil.assess({
        deviceCount: 6000,
        pollsDuePerMinute: 1200,
        pollsPerMinute: 6000 / 31,
        copies: copies(5),
      });

    function behind(
      installKind: ServerInstallKind | undefined,
      probe: Partial<InstallationHealthProbeBehind>,
    ): InstallationHealthFinding {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.probeFindings(
          quiet({
            installKind: installKind,
            globalProbesBehind: [
              {
                id: "33333333-3333-4333-8333-333333333333",
                name: "Probe-1",
                since: "2026-12-03T11:20:00.000Z",
                ...probe,
              },
            ],
          }),
        );

      expect(findings).toHaveLength(1);

      return findings[0]!;
    }

    const MONITORS: Partial<InstallationHealthProbeBehind> = {
      work: ProbeBehindWork.MonitorChecks,
    };
    const DEVICES: Partial<InstallationHealthProbeBehind> = {
      work: ProbeBehindWork.DevicePolls,
    };

    test("probe-1, set by GLOBAL_PROBE_1_* in its .env: its own setting there, then up -d", () => {
      const probeOne: Partial<InstallationHealthProbeBehind> = {
        configEnvPrefix: "GLOBAL_PROBE_1",
      };
      const cases: Array<
        [Partial<InstallationHealthProbeBehind>, string | undefined, string]
      > = [
        [
          MONITORS,
          quickstartOf(INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.monitorChecks),
          "GLOBAL_PROBE_1_MONITORING_WORKERS",
        ],
        [
          DEVICES,
          quickstartOf(INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePolls),
          "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
        ],
        [
          { ...DEVICES, capacity: ONE_COPY },
          quickstartOf(
            INSTALLATION_HEALTH_COMPOSE_PROBE_FIX_ON.devicePollsOneCopy,
          ),
          "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
        ],
        [
          { ...DEVICES, capacity: FIVE_COPIES },
          INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX.devicePollsCopies,
          "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
        ],
      ];

      for (const [probe, fix, setting] of cases) {
        const finding: InstallationHealthFinding = behind(QUICKSTART, {
          ...probeOne,
          ...probe,
        });

        expect(finding.fix).toBe(fix);
        expect(finding.values["setting"]).toBe(setting);
        expect(finding.fixSentence).not.toMatch(NOT_ON_THE_QUICKSTART);
        expect(finding.fixSentence).toContain(
          `${setting} in .env beside compose.quickstart.yml`,
        );
      }
    });

    test("a probe set by settings the quickstart does not read is one run by hand there, and Compose's own elsewhere", () => {
      const probeTwo: Partial<InstallationHealthProbeBehind> = {
        configEnvPrefix: "GLOBAL_PROBE_2",
      };
      const cases: Array<[Partial<InstallationHealthProbeBehind>, string]> = [
        [MONITORS, INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.monitorChecks],
        [DEVICES, INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePolls],
        [
          { ...DEVICES, capacity: ONE_COPY },
          INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsOneCopy,
        ],
        [
          { ...DEVICES, capacity: FIVE_COPIES },
          INSTALLATION_HEALTH_CUSTOM_PROBE_FIX.devicePollsCopies,
        ],
      ];

      for (const [probe, fix] of cases) {
        const finding: InstallationHealthFinding = behind(QUICKSTART, {
          ...probeTwo,
          ...probe,
        });

        expect(finding.fix).toBe(fix);
        expect(finding.fixSentence).not.toContain("GLOBAL_PROBE_2");
        expect(finding.fixSentence).not.toMatch(NOT_ON_THE_QUICKSTART);
      }

      // Docker Compose, and a server that cannot tell, name probe-2's own, as before.
      for (const installKind of NOT_QUICKSTART) {
        const finding: InstallationHealthFinding = behind(installKind, {
          ...probeTwo,
          ...MONITORS,
        });

        expect(finding.fix).toBe(
          INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
        );
        expect(finding.values["setting"]).toBe(
          "GLOBAL_PROBE_2_MONITORING_WORKERS",
        );
      }
    });

    test("one that says nothing of how it is run: probe-1's settings, if it is probe-1, and never a Helm value", () => {
      const cases: Array<[Partial<InstallationHealthProbeBehind>, string]> = [
        [
          MONITORS,
          InstallationHealthUtil.getFix(
            InstallationHealthFindingId.GlobalProbeBehind,
            QUICKSTART,
          ),
        ],
        [
          DEVICES,
          InstallationHealthUtil.getFix(
            InstallationHealthFindingId.GlobalProbeDevicesBehind,
            QUICKSTART,
          ),
        ],
        [
          { ...DEVICES, capacity: ONE_COPY },
          quickstartOf(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.oneCopy)!,
        ],
        [
          { ...DEVICES, capacity: FIVE_COPIES },
          quickstartOf(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX_ON.copies)!,
        ],
      ];

      for (const [probe, fix] of cases) {
        const finding: InstallationHealthFinding = behind(QUICKSTART, probe);

        expect(finding.fix).toBe(fix);
        expect(filled(finding.fix || "")).not.toMatch(NOT_ON_THE_QUICKSTART);
        expect(finding.fix).toContain("compose.quickstart.yml");
      }

      // Every other install reads the sized words for both, as before.
      for (const installKind of NOT_QUICKSTART) {
        expect(
          behind(installKind, { ...DEVICES, capacity: ONE_COPY }).fix,
        ).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy);
        expect(
          behind(installKind, { ...DEVICES, capacity: FIVE_COPIES }).fix,
        ).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies);
        expect(
          behind(installKind, {
            ...DEVICES,
            capacity: ONE_COPY,
            configEnvPrefix: "GLOBAL_PROBE_1",
          }).fix,
        ).toBe(INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy);
      }
    });

    test("inverted batching on probe-1 names its settings in the quickstart's .env, and Compose's config.env elsewhere", () => {
      const batching: (
        installKind: ServerInstallKind | undefined,
      ) => InstallationHealthFinding = (
        installKind: ServerInstallKind | undefined,
      ): InstallationHealthFinding => {
        const replica: ProbeReplicaDiagnostics = parseProbeReplicaDiagnostics({
          instanceId: "a",
          hostname: "a",
          reportedAt: "2026-12-03T12:00:00.000Z",
          monitoringWorkers: 50,
          monitorFetchLimit: 1,
          configEnvPrefix: "GLOBAL_PROBE_1",
        })!;
        const fleet: ProbeFleetDiagnosticsSummary = {
          probes: [
            {
              probeId: "22222222-2222-4222-8222-222222222222",
              probeName: "Probe-1",
              replicas: [replica],
              evaluation: {
                replicaCount: 1,
                healthyReplicaCount: 0,
                unhealthyReplicaCount: 1,
                issues: [],
                issueCountsByKind: {
                  [ProbeReplicaIssueKind.InvertedBatching]: 1,
                },
              },
            },
          ],
          totalReplicaCount: 1,
          unhealthyReplicaCount: 1,
          issueCountsByKind: { [ProbeReplicaIssueKind.InvertedBatching]: 1 },
        };

        return findingsOf(
          InstallationHealthUtil.probeFleetFindings(
            quiet({ installKind: installKind, probeFleetDiagnostics: fleet }),
          ),
          [InstallationHealthFindingId.ProbeInvertedBatching],
        )[0]!;
      };

      expect(batching(QUICKSTART).fix).toBe(
        INSTALLATION_HEALTH_QUICKSTART_PROBE_MORE_FIX.invertedBatching,
      );

      for (const installKind of NOT_QUICKSTART) {
        expect(batching(installKind).fix).toBe(
          INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.invertedBatching,
        );
      }
    });
  });
});

describe("the Capacity page's and its emails' settings", () => {
  const SETTINGS: Array<InstanceCapacitySetting> = Object.values(
    InstanceCapacitySetting,
  );
  // ClickHouse's disk, by how the server was installed (#12783).
  const CLICKHOUSE_DISK_SETTINGS: Array<InstanceCapacitySetting> = [
    InstanceCapacitySetting.ClickhouseDiskKubernetes,
    InstanceCapacitySetting.ClickhouseDiskDockerCompose,
    InstanceCapacitySetting.ClickhouseDisk,
  ];

  function capacityFacts(
    installKind: ServerInstallKind | undefined,
  ): InstanceCapacityFacts {
    return {
      valkey: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: 95,
          maxBytes: 100,
        },
      ],
      queues: [{ queue: "Worker", oldestWaitingMs: 20 * 60 * 1000 }],
      postgres: { inUse: 95, max: 100 },
      probes: [
        { probeId: "p1", probeName: "Probe-1", monitors: 100, late: 50 },
      ],
      hasGlobalProbes: true,
      isTelemetryWriterShedding: false,
      valkeyRefusePercent: 85,
      installKind: installKind,
    };
  }

  // Each setting's sentence as a result says it, filled in.
  function said(result: InstanceCapacityResult): string {
    const words: ReturnType<typeof InstanceCapacityUtil.getWords> =
      InstanceCapacityUtil.getWords(result, ENGLISH);

    return fillTemplate(words.setting.template, {
      ...words.setting.values,
      ...words.setting.slots,
    });
  }

  test.each(SETTINGS)(
    "%s has a Docker Compose sentence and a Kubernetes one, each with its own slots",
    (setting: InstanceCapacitySetting) => {
      const compose: InstanceCapacitySettingSentence =
        INSTANCE_CAPACITY_SETTINGS[setting].on[ServerInstallKind.DockerCompose];
      const kubernetes: InstanceCapacitySettingSentence =
        INSTANCE_CAPACITY_SETTINGS[setting].on[ServerInstallKind.Kubernetes];

      /*
       * A Docker Compose slot is a setting of config.env (or the external
       * datastore's own). ClickHouse's disk has no such setting (#12783):
       * its slot names the Docker volume that holds ClickHouse's data on
       * the server's own disk, never a Helm value.
       */
      expect(Object.keys(compose.slots).length).toBeGreaterThan(0);

      for (const name of Object.values(compose.slots)) {
        expect({
          setting,
          name,
          compose:
            ENVIRONMENT_SETTING.test(name) ||
            name === "maxmemory" ||
            (CLICKHOUSE_DISK_SETTINGS.includes(setting) &&
              name === "clickhouse"),
        }).toEqual({ setting, name, compose: true });
      }

      expect(compose.template).not.toMatch(/Helm|helm|kubectl/);
      expect(kubernetes.template).not.toMatch(COMPOSE_ONLY);

      for (const name of Object.values(kubernetes.slots)) {
        expect({ setting, name, env: ENVIRONMENT_SETTING.test(name) }).toEqual({
          setting,
          name,
          env: false,
        });
      }

      // Each template uses its slots, and only those or the figures given.
      for (const sentence of [compose, kubernetes]) {
        for (const placeholder of getTemplatePlaceholders(sentence.template)) {
          expect({
            setting,
            placeholder,
            known:
              placeholder in sentence.slots ||
              ["share", "persistenceShare"].includes(placeholder),
          }).toEqual({ setting, placeholder, known: true });
        }
      }
    },
  );

  test("on Docker Compose no setting a check says names a Helm value; on Kubernetes none names config.env", () => {
    const compose: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({
        facts: capacityFacts(ServerInstallKind.DockerCompose),
      });
    const kubernetes: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({
        facts: capacityFacts(ServerInstallKind.Kubernetes),
      });

    // ClickHouse's disk is a capacity check too (#12783), and PostgreSQL's (#12766).
    expect(compose).toHaveLength(6);

    for (const result of compose) {
      expect(result.installKind).toBe(ServerInstallKind.DockerCompose);
      expect(said(result)).not.toMatch(
        /keda|replicaCount|pgbouncer\.enabled|databaseMaxOpenConnections|Helm|valkey\.master/,
      );
    }

    for (const result of kubernetes) {
      expect(said(result)).not.toMatch(COMPOSE_ONLY);
    }

    const workers: InstanceCapacityResult = compose.find(
      (result: InstanceCapacityResult): boolean => {
        return result.setting === InstanceCapacitySetting.Workers;
      },
    )!;

    expect(said(workers)).toContain("worker profile");
    expect(said(workers)).toContain("WORKER_REPLICAS");
    expect(
      said(
        compose.find((result: InstanceCapacityResult): boolean => {
          return result.setting === InstanceCapacitySetting.ValkeyMemory;
        })!,
      ),
    ).toContain("SCALE_VALKEY_MAX_MEMORY");
    expect(
      said(
        compose.find((result: InstanceCapacityResult): boolean => {
          return result.setting === InstanceCapacitySetting.PgBouncer;
        })!,
      ),
    ).toContain("DATABASE_HOST=pgbouncer");
  });

  test("a server that cannot tell, or a result from before #12793, names the setting as it always did", () => {
    const unknown: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({
        facts: capacityFacts(ServerInstallKind.Unknown),
      });
    const notTold: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({ facts: capacityFacts(undefined) });

    expect(notTold.map(said)).toEqual(unknown.map(said));

    for (const result of notTold) {
      expect(result.installKind).toBe(undefined);
      expect(
        InstanceCapacityUtil.getWords(result, ENGLISH).setting.template,
      ).toBe(INSTANCE_CAPACITY_SETTINGS[result.setting].template);
    }
  });

  test("the install a result is worded for survives the API's round trip", () => {
    const [result] = InstanceCapacityUtil.evaluate({
      facts: capacityFacts(ServerInstallKind.DockerCompose),
    });

    expect(
      InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result)))!
        .installKind,
    ).toBe(ServerInstallKind.DockerCompose);
    expect(
      InstanceCapacityUtil.parseResult({ ...result, installKind: "helm" })!
        .installKind,
    ).toBe(undefined);
  });

  test("every admin locale has each install's sentence, with its placeholders", () => {
    for (const language of ["en", "de", "fa", "ja", "ar", "zh-CN"]) {
      const locale: Record<string, unknown> = readLocale(language);

      for (const setting of SETTINGS) {
        for (const sentence of Object.values(
          INSTANCE_CAPACITY_SETTINGS[setting].on,
        )) {
          const template: string = sentence.template;

          expect({ language, template, has: typeof locale[template] }).toEqual({
            language,
            template,
            has: "string",
          });
          expect(
            getTemplatePlaceholders(String(locale[template])).sort(),
          ).toEqual(getTemplatePlaceholders(template).sort());
        }
      }
    }
  });

  /*
   * The standalone quickstart (#13405): the .env beside
   * compose.quickstart.yml and docker compose -f compose.quickstart.yml up
   * -d, never config.env, npm or a Helm value. Every other install reads
   * the sentence it read before.
   */
  test("on the quickstart, each setting a check says is the quickstart's own; every other install reads its own as before", () => {
    const quickstart: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({ facts: capacityFacts(QUICKSTART) });

    expect(quickstart).toHaveLength(6);

    for (const result of quickstart) {
      expect(result.installKind).toBe(QUICKSTART);
      expect({
        setting: result.setting,
        forbidden: NOT_ON_THE_QUICKSTART.exec(said(result))?.[0],
      }).toEqual({ setting: result.setting, forbidden: undefined });
    }

    expect(
      said(
        quickstart.find((result: InstanceCapacityResult): boolean => {
          return result.setting === InstanceCapacitySetting.ValkeyMemory;
        })!,
      ),
    ).toBe(
      "Give Valkey more memory: raise VALKEY_MAX_MEMORY in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. On an external Valkey, raise its maxmemory.",
    );

    for (const setting of SETTINGS) {
      const on: (typeof INSTANCE_CAPACITY_SETTINGS)[InstanceCapacitySetting]["on"] =
        INSTANCE_CAPACITY_SETTINGS[setting].on;

      expect(InstanceCapacityUtil.getSettingSentence(setting, QUICKSTART)).toBe(
        on[ServerInstallKind.DockerComposeQuickstart],
      );
      expect(
        InstanceCapacityUtil.getSettingSentence(
          setting,
          ServerInstallKind.DockerCompose,
        ),
      ).toBe(on[ServerInstallKind.DockerCompose]);
      expect(
        InstanceCapacityUtil.getSettingSentence(
          setting,
          ServerInstallKind.Kubernetes,
        ),
      ).toBe(on[ServerInstallKind.Kubernetes]);

      for (const installKind of [ServerInstallKind.Unknown, undefined]) {
        expect(
          InstanceCapacityUtil.getSettingSentence(setting, installKind),
        ).toEqual({
          template: INSTANCE_CAPACITY_SETTINGS[setting].template,
          slots: INSTANCE_CAPACITY_SETTINGS[setting].slots,
        });
      }
    }
  });

  /*
   * #13030: when OneUptime cannot tell how it was installed (Unknown or
   * undefined), every install-agnostic Capacity setting names BOTH Docker
   * Compose and Kubernetes/Helm, never Helm values alone. And for Workers,
   * when queueJobsRunBy is known, it names the tier that runs the jobs
   * (app, workers, or critical workers) in both installs' words.
   */
  test("when the install is unknown, every install-agnostic Capacity setting names both Docker Compose and Kubernetes, never Helm alone (#13030)", () => {
    const INSTALL_AGNOSTIC_SETTINGS: Array<InstanceCapacitySetting> = [
      InstanceCapacitySetting.ValkeyMemory,
      InstanceCapacitySetting.Workers,
      InstanceCapacitySetting.TelemetryWriters,
      InstanceCapacitySetting.PgBouncer,
      InstanceCapacitySetting.PgBouncerPools,
      InstanceCapacitySetting.PostgresDiskExternal,
      InstanceCapacitySetting.ClickhouseDisk,
      InstanceCapacitySetting.ProbeCapacity,
    ];
    const NAMES_DOCKER_COMPOSE: RegExp = /Docker Compose/;
    const NAMES_KUBERNETES_OR_HELM: RegExp =
      /Kubernetes|Helm|valkey\.master|pgbouncer\.defaultPoolSize/;

    for (const setting of INSTALL_AGNOSTIC_SETTINGS) {
      for (const installKind of [ServerInstallKind.Unknown, undefined]) {
        const sentence: InstanceCapacitySettingSentence =
          InstanceCapacityUtil.getSettingSentence(setting, installKind);
        const text: string = fillTemplate(sentence.template, {
          share: "75%",
          persistenceShare: "60%",
          ...sentence.slots,
        });

        expect({
          setting,
          installKind,
          compose: NAMES_DOCKER_COMPOSE.test(text),
          kubernetes: NAMES_KUBERNETES_OR_HELM.test(text),
        }).toEqual({
          setting,
          installKind,
          compose: true,
          kubernetes: true,
        });
      }
    }

    // Known installs stay single-install for every setting and every queueJobsRunBy tier.
    const HELM_VALUES: RegExp =
      /keda|replicaCount|pgbouncer\.enabled|databaseMaxOpenConnections|\bHelm\b|\bhelm\b|valkey\.master|clickhouse\.persistence|postgresql\.primary|postgresOperator\.cnpg|externalPostgres\.volumeSize/;

    for (const runBy of [
      undefined,
      QueueJobsRunBy.App,
      QueueJobsRunBy.Workers,
      QueueJobsRunBy.CriticalWorkers,
    ]) {
      const composeSentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          ServerInstallKind.DockerCompose,
          runBy,
        );
      const composeText: string = fillTemplate(
        composeSentence.template,
        composeSentence.slots,
      );

      expect(HELM_VALUES.test(composeText)).toBe(false);

      const kubernetesSentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          ServerInstallKind.Kubernetes,
          runBy,
        );
      const kubernetesText: string = fillTemplate(
        kubernetesSentence.template,
        kubernetesSentence.slots,
      );

      expect(COMPOSE_ONLY.test(kubernetesText)).toBe(false);

      const quickstartSentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          QUICKSTART,
          runBy,
        );
      const quickstartText: string = fillTemplate(
        quickstartSentence.template,
        quickstartSentence.slots,
      );

      expect(NOT_ON_THE_QUICKSTART.exec(quickstartText)?.[0]).toBeUndefined();

      // Unknown and undefined agree for every queueJobsRunBy tier and name both installs.
      const unknownSentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          ServerInstallKind.Unknown,
          runBy,
        );
      const undefinedSentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.Workers,
          undefined,
          runBy,
        );

      expect(unknownSentence).toEqual(undefinedSentence);

      const unknownText: string = fillTemplate(
        unknownSentence.template,
        unknownSentence.slots,
      );

      expect(NAMES_DOCKER_COMPOSE.test(unknownText)).toBe(true);
      expect(NAMES_KUBERNETES_OR_HELM.test(unknownText)).toBe(true);

      if (runBy) {
        expect(unknownSentence).toBe(
          INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH[runBy],
        );
      }
    }

    // When the app runs the jobs on an unknown install, never name worker.replicaCount.
    const appOnUnknown: InstanceCapacitySettingSentence =
      InstanceCapacityUtil.getSettingSentence(
        InstanceCapacitySetting.Workers,
        ServerInstallKind.Unknown,
        QueueJobsRunBy.App,
      );
    const appText: string = fillTemplate(
      appOnUnknown.template,
      appOnUnknown.slots,
    );

    expect(appText).toContain("COMPOSE_PROFILES=worker");
    expect(appText).toContain("app.replicaCount");
    expect(appText).toContain("worker.enabled");
    expect(appText).not.toContain("worker.replicaCount");

    // Every both-installs workers sentence is in every checked Admin Dashboard locale.
    for (const language of ["en", "de", "fa", "ja", "ar", "zh-CN"]) {
      const locale: Record<string, unknown> = readLocale(language);

      for (const sentence of Object.values(
        INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH,
      )) {
        const template: string = sentence.template;

        expect({ language, template, has: typeof locale[template] }).toEqual({
          language,
          template,
          has: "string",
        });
        expect(
          getTemplatePlaceholders(String(locale[template])).sort(),
        ).toEqual(getTemplatePlaceholders(template).sort());
      }
    }
  });
});

/*
 * WHAT ADOPT ENCRYPTION_SECRET SAYS NEXT (#13405): on the standalone
 * quickstart, the .env beside compose.quickstart.yml and its own docker
 * compose commands; every other install reads the words for both.
 */
describe("Adopt ENCRYPTION_SECRET's words, by install", () => {
  test.each(["adopted", "incomplete"] as const)(
    "%s: the quickstart reads its own words, every other install the words for both",
    (words: "adopted" | "incomplete") => {
      expectQuickstartWords({
        name: words,
        quickstart: getEncryptionSecretAdoptionWords({
          words: words,
          installKind: QUICKSTART,
        }),
        both: ENCRYPTION_SECRET_ADOPTION_WORDS[words],
      });

      for (const installKind of NOT_QUICKSTART) {
        expect(
          getEncryptionSecretAdoptionWords({
            words: words,
            installKind: installKind,
          }),
        ).toBe(ENCRYPTION_SECRET_ADOPTION_WORDS[words]);
      }
    },
  );
});
