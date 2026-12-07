import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallKindWords,
  getInstallKindWords,
  readServerInstallKind,
} from "../../../Types/InstallationHealth/InstallKindWords";
import { getMigrationFixOn } from "../../../Types/InstallationHealth/MigrateJob";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_SETTINGS,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacitySettingSentence,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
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
    // Queries waited for OneUptime's own pool as the check began and ended (#12767).
    postgresPool: {
      max: 50,
      total: 50,
      idle: 0,
      waitingAtStart: 3,
      waiting: 5,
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

  return fixes;
}

const CONVERTED: Array<InstallationHealthFindingId> = (
  Object.keys(INSTALLATION_HEALTH_WORDS) as Array<InstallationHealthFindingId>
).filter((id: InstallationHealthFindingId): boolean => {
  return Boolean(INSTALLATION_HEALTH_WORDS[id].fixOn);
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
        // #12773: VALKEY_APPEND_ONLY=yes, or the chart's Valkey persistence.
        InstallationHealthFindingId.ValkeyRestarted,
      ].sort(),
    );
  });

  test.each(CONVERTED)(
    "%s: each install's fix has the placeholders of the one for both, and names its own install's steps only",
    (id: InstallationHealthFindingId) => {
      const words: { fix: string; fixOn?: InstallKindWords } =
        INSTALLATION_HEALTH_WORDS[id];
      const compose: string = words.fixOn![ServerInstallKind.DockerCompose];
      const kubernetes: string = words.fixOn![ServerInstallKind.Kubernetes];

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
    for (const language of ["en", "de", "fa", "ja", "ar", "zh-CN"]) {
      const locale: Record<string, unknown> = readLocale(language);

      for (const id of CONVERTED) {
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
});
