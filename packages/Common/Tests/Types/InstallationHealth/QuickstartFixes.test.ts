import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  QUEUE_BACKLOG_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthDatastoreErrorKind } from "../../../Types/InstallationHealth/DatastoreErrors";
import {
  NetworkCheckOutcome,
  NetworkCheckService,
} from "../../../Types/InstallationHealth/NetworkCheck";
import { PostgresVolumeSource } from "../../../Types/InstallationHealth/PostgresDisk";
import {
  ProcessEnd,
  ProcessEndedBoot,
  ProcessRunning,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { InstallationHealthQueue } from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { TwilioCallbackKey } from "../../../Types/InstallationHealth/TwilioCallbacks";
import { InstallationHealthUpgradeState } from "../../../Types/InstallationHealth/UpgradeHealth";
import InstanceCapacityUtil, {
  InstanceCapacitySetting,
  InstanceCapacitySettingSentence,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { QueueJobsRunBy } from "../../../Types/InstanceCapacity/QueueWait";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";
import fs from "fs";
import path from "path";

/*
 * NO FIX THE STANDALONE QUICKSTART SHOWS NAMES WHAT IT DOES NOT HAVE
 * (#13059).
 *
 * The standalone quickstart (compose.quickstart.yml) has no config.env, no
 * npm scripts, no Helm values and none of the full install's Compose files
 * and profiles: its settings go in the .env beside compose.quickstart.yml,
 * and docker compose -f compose.quickstart.yml up -d applies them.
 * OneUptime knows when it is the quickstart
 * (INSTALLED_WITH=docker-compose-quickstart), and names its steps in every
 * fix it can show there:
 *
 *   - every finding of the catalogue, as getFix words it for the quickstart;
 *   - every sentence a Health module words for the quickstart, in every
 *     language the Admin Dashboard speaks;
 *   - the findings the checks raise on a quickstart in trouble, filled in;
 *   - what the quickstart's doctor prints of them;
 *   - and each setting those fixes name is one compose.quickstart.yml
 *     hands on from .env.
 */

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const QUICKSTART: ServerInstallKind = ServerInstallKind.DockerComposeQuickstart;

const EARLIER: string = "2026-11-10T09:30:00.000Z";
const NOW: number = Date.parse(EARLIER);
const MINUTE: number = 60 * 1000;
const GB: number = 1000 ** 3;

const minutesBefore: (minutes: number) => string = (
  minutes: number,
): string => {
  return new Date(NOW - minutes * MINUTE).toISOString();
};

/*
 * What the quickstart does not have: config.env, npm, the full install's
 * Compose files, profiles and diagnose.sh, Helm and kubectl, a bare
 * `docker compose` that would not find compose.quickstart.yml, and Helm
 * values, which are camelCase or dotted paths (worker.enabled,
 * deployment.databaseMaxOpenConnections). ClickHouse's own tables
 * (system.mutations), "e.g." and "i.e." are no Helm value.
 */
const NOT_ON_THE_QUICKSTART_WORDS: RegExp =
  /config\.env|\bnpm\b|docker-compose\.|diagnose\.sh|COMPOSE_PROFILES|COMPOSE_FILE|--profile|\bHelm\b|\bhelm\b|kubectl|values\.yaml|docker compose (?!-f compose\.quickstart\.yml)|\b[a-z]+[A-Z][A-Za-z]*\b|\b(?!system\.)[a-z]+\.(?!env\b|yml\b|json\b|tar\b|dump\b|quickstart\b|seccomp\b|g\.|e\.)[a-z][A-Za-z]*/;

// An address, which a fix line may end with: its host is no Helm value.
const ADDRESS: RegExp = /\bhttps?:\/\/\S+/g;

// A placeholder, filled in where the fix is shown: its name is no Helm value.
const PLACEHOLDER: RegExp = /\{\{\s*[A-Za-z0-9_.]+\s*\}\}/g;

/*
 * The words of what runs around OneUptime, which are no Helm value either:
 * a proxy of your own (Traefik's passHostHeader, ingress-nginx's
 * annotations, HAProxy's req.body_size), gRPC and its OTLP paths, the
 * kernel's ping setting and the resolver's file.
 */
const NOT_ONEUPTIMES_OWN: RegExp =
  /\bgRPC\b|\/opentelemetry\.proto\.collector\.\*?|@otlpGrpc\b|\bnginx\.ingress\.kubernetes\.io\/[a-z-]+|\bnginx\.org\/[a-z-]+|\bpassHostHeader\b|\bforwardedHeaders\.trustedIPs\b|\bmaxRequestBodyBytes\b|\breq\.body_size\b|\bnet\.ipv4\.[a-z_]+|\/etc\/resolv\.conf\b|\bresolv\.conf\b/g;

/*
 * The findings the quickstart never raises, each with why. Their fixes name
 * the steps of the install that raises them.
 */
const NEVER_ON_THE_QUICKSTART: Partial<
  Record<InstallationHealthFindingId, string>
> = {
  [InstallationHealthFindingId.ChartConfiguration]:
    "the Helm chart's own findings, which only a Kubernetes install reports",
  [InstallationHealthFindingId.ClusterCheck]:
    "the findings diagnose.sh reports from a Kubernetes cluster",
  [InstallationHealthFindingId.ClusterChecksOverdue]:
    "diagnose.sh's schedule, which only a Kubernetes cluster runs",
  [InstallationHealthFindingId.HostCheck]:
    "the findings npm run doctor -- --report posts: the quickstart's doctor posts none",
  [InstallationHealthFindingId.HostChecksOverdue]:
    "npm run doctor's schedule (DOCTOR_SCHEDULE), which the quickstart does not have",
};

function namesWhatTheQuickstartLacks(text: string | null): string | null {
  return (
    NOT_ON_THE_QUICKSTART_WORDS.exec(
      String(text || "")
        .replace(ADDRESS, "<address>")
        .replace(PLACEHOLDER, "<value>")
        .replace(NOT_ONEUPTIMES_OWN, "<not OneUptime's>"),
    )?.[0] || null
  );
}

// compose.quickstart.yml, as the generator wrote it.
const QUICKSTART_COMPOSE: string = fs.readFileSync(
  path.join(REPOSITORY_ROOT, "compose.quickstart.yml"),
  "utf8",
);

/*
 * A setting the quickstart reads from .env: compose.quickstart.yml fills it
 * in (${NAME}) or hands it on as it is (NAME: null).
 */
function isReadFromDotEnv(name: string): boolean {
  return (
    QUICKSTART_COMPOSE.includes(`\${${name}:`) ||
    QUICKSTART_COMPOSE.includes(`\${${name}}`) ||
    new RegExp(`^\\s+${name}: null$`, "m").test(QUICKSTART_COMPOSE)
  );
}

// The settings a sentence names: UPPER_SNAKE_CASE words, with an underscore.
function settingsNamedIn(text: string): Array<string> {
  return Array.from(
    new Set(text.match(/\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+\b/g) || []),
  );
}

/*
 * The settings a quickstart fix names that compose.quickstart.yml does not
 * hand on from .env, each with why a fix names it.
 */
const NAMED_BUT_NOT_READ_FROM_DOT_ENV: Record<string, string> = {
  NODE_TLS_REJECT_UNAUTHORIZED:
    "insecure-tls-bypass says to take it out of the Compose file that sets it: .env hands it to no container",
  PROBE_NETWORK_DEVICE_POLL_CONCURRENCY:
    "the setting of the probe's copies on other hosts, custom probes that read it themselves: probe-1 reads GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
};

// One of the installation's own scripts, or a module, as Node loads it.
function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

type QuickstartWords = { where: string; words: string };

// A name that says it is the quickstart's.
const SAYS_QUICKSTART: RegExp = /quickstart/i;

// What a sentence has between its words.
const WHITESPACE: RegExp = /\s/;

/*
 * Every sentence a module holds for the quickstart, wherever in its exports:
 * under the quickstart's install kind (fixOn's "docker-compose-quickstart"),
 * or under a name that says quickstart (GLOBAL_PROBE_RELEASE_FIXES.quickstart,
 * QUEUE_JOBS_ON_QUICKSTART).
 */
function collectQuickstartWords(data: {
  value: unknown;
  where: string;
  isQuickstarts: boolean;
  found: Array<QuickstartWords>;
  seen: Set<unknown>;
}): void {
  if (typeof data.value === "string") {
    // A sentence: a guide's path or a setting's prefix is not one.
    if (data.isQuickstarts && WHITESPACE.test(data.value)) {
      data.found.push({ where: data.where, words: data.value });
    }

    return;
  }

  if (
    !data.value ||
    typeof data.value !== "object" ||
    data.seen.has(data.value)
  ) {
    return;
  }

  data.seen.add(data.value);

  for (const [key, child] of Object.entries(
    data.value as Record<string, unknown>,
  )) {
    collectQuickstartWords({
      value: child,
      where: `${data.where}.${key}`,
      isQuickstarts: data.isQuickstarts || SAYS_QUICKSTART.test(key),
      found: data.found,
      seen: data.seen,
    });
  }
}

const MODULE_DIRECTORIES: Array<string> = [
  "packages/Common/Types/InstallationHealth",
  "packages/Common/Types/Probe",
  "packages/Common/Types/InstanceCapacity",
  // The capacity plan's change on the quickstart (#13405).
  "packages/Common/Types/Capacity",
];

function quickstartWordsOfEveryModule(): Array<QuickstartWords> {
  const found: Array<QuickstartWords> = [];
  const seen: Set<unknown> = new Set();

  for (const directory of MODULE_DIRECTORIES) {
    for (const file of fs
      .readdirSync(path.join(REPOSITORY_ROOT, directory))
      .sort()) {
      if (!file.endsWith(".ts")) {
        continue;
      }

      collectQuickstartWords({
        value: requireScript(path.join(directory, file)),
        where: file,
        isQuickstarts: false,
        found: found,
        seen: seen,
      });
    }
  }

  return found;
}

describe("every finding's fix, as the quickstart reads it", () => {
  const IDS: Array<InstallationHealthFindingId> = Object.values(
    InstallationHealthFindingId,
  ).filter((id: InstallationHealthFindingId): boolean => {
    return !NEVER_ON_THE_QUICKSTART[id];
  });

  test.each(IDS)(
    "%s names none of what the quickstart does not have, with the placeholders of the fix for both",
    (id: InstallationHealthFindingId) => {
      const fix: string = InstallationHealthUtil.getFix(id, QUICKSTART);

      expect({ id, names: namesWhatTheQuickstartLacks(fix) }).toEqual({
        id,
        names: null,
      });
      expect(getTemplatePlaceholders(fix).sort()).toEqual(
        getTemplatePlaceholders(INSTALLATION_HEALTH_WORDS[id].fix).sort(),
      );
    },
  );

  test("the findings it never raises are findings, each with why", () => {
    for (const [id, why] of Object.entries(NEVER_ON_THE_QUICKSTART)) {
      expect(Object.values(InstallationHealthFindingId)).toContain(id);
      expect(String(why).length).toBeGreaterThan(0);
    }
  });
});

describe("every sentence a Health module words for the quickstart", () => {
  const WORDS: Array<QuickstartWords> = quickstartWordsOfEveryModule();

  test("there are some, in the catalogue and in the modules", () => {
    const files: Set<string> = new Set(
      WORDS.map((found: QuickstartWords): string => {
        return found.where.split(".ts.")[0]!;
      }),
    );

    expect(files.has("InstallationHealth")).toBe(true);
    expect(files.size).toBeGreaterThan(10);
  });

  test("none names what the quickstart does not have", () => {
    for (const { where, words } of WORDS) {
      expect({ where, names: namesWhatTheQuickstartLacks(words) }).toEqual({
        where,
        names: null,
      });
    }
  });

  test("each setting they name is one compose.quickstart.yml hands on from .env", () => {
    for (const { where, words } of WORDS) {
      for (const setting of settingsNamedIn(words)) {
        expect({
          where,
          setting,
          read:
            isReadFromDotEnv(setting) ||
            Boolean(NAMED_BUT_NOT_READ_FROM_DOT_ENV[setting]),
        }).toEqual({ where, setting, read: true });
      }
    }
  });

  test("the settings named but not read from .env are each named by a fix", () => {
    const named: Set<string> = new Set(
      WORDS.flatMap((found: QuickstartWords): Array<string> => {
        return settingsNamedIn(found.words);
      }),
    );

    for (const setting of Object.keys(NAMED_BUT_NOT_READ_FROM_DOT_ENV)) {
      expect({ setting, named: named.has(setting) }).toEqual({
        setting,
        named: true,
      });
      expect(isReadFromDotEnv(setting)).toBe(false);
    }
  });

  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has each, in its own words, with its placeholders",
    (language: string) => {
      const locale: Record<string, unknown> = JSON.parse(
        fs.readFileSync(
          path.join(
            REPOSITORY_ROOT,
            "packages/App/FeatureSet/AdminDashboard/src/Locales",
            `${language}.json`,
          ),
          "utf8",
        ),
      ) as Record<string, unknown>;

      for (const { where, words } of WORDS) {
        const translated: unknown = locale[words];

        expect({ language, where, has: typeof translated }).toEqual({
          language,
          where,
          has: "string",
        });
        expect({
          language,
          where,
          placeholders: getTemplatePlaceholders(String(translated)).sort(),
        }).toEqual({
          language,
          where,
          placeholders: getTemplatePlaceholders(words).sort(),
        });

        if (language !== "en") {
          expect({ language, where, isEnglish: translated === words }).toEqual({
            language,
            where,
            isEnglish: false,
          });
        }
      }
    },
  );
});

/*
 * A QUICKSTART IN TROUBLE: the findings whose fix differs by install, each
 * raised on the quickstart, its app running every role, as
 * compose.quickstart.yml runs it.
 */
function quickstartFacts(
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
    installKind: QUICKSTART,
    ...overrides,
  };
}

// Every queue a server works, nothing waiting.
const QUEUES: Array<InstallationHealthQueue> = [
  "Worker",
  "WorkerCritical",
  "WorkerNotifications",
  "Telemetry",
  "MonitorIngest",
  "RecordCreatedFollowUp",
].map((name: string): InstallationHealthQueue => {
  return { name, waiting: 0, workers: 1, overdue: 0 };
});

function queuesWith(
  changed: Record<string, Partial<InstallationHealthQueue>>,
): Array<InstallationHealthQueue> {
  return QUEUES.map(
    (queue: InstallationHealthQueue): InstallationHealthQueue => {
      return { ...queue, ...(changed[queue.name] || {}) };
    },
  );
}

// The quickstart's app, which runs every role.
function app(overrides: Partial<ProcessRunning> = {}): ProcessRunning {
  return {
    bootId: "app-now",
    hostname: "3f2a9c1d0b7e",
    role: "all",
    version: "18.4.0",
    startedAt: minutesBefore(30),
    reportedAt: EARLIER,
    heapUsedBytes: 400 * 1000 * 1000,
    heapLimitBytes: 2000 * 1000 * 1000,
    rssBytes: 600 * 1000 * 1000,
    memoryLimitBytes: null,
    longestGcPauseMs: 12,
    samples: [],
    build: null,
    config: null,
    uncleanRestartsLastHour: 0,
    ...overrides,
  };
}

// Three ends of the app in the last hour, each as `end` says.
function restarts(
  end: ProcessEnd,
  error: string | null,
  memoryPercent: number | null,
): Array<ProcessEndedBoot> {
  return [5, 10, 15].map((minutes: number): ProcessEndedBoot => {
    return {
      bootId: `${end}-${minutes}`,
      hostname: `${end}-host`,
      role: "all",
      version: "18.4.0",
      startedAt: minutesBefore(minutes + 4),
      endedAt: minutesBefore(minutes),
      end: end,
      error: error,
      memoryPercent: memoryPercent,
      isRestarted: true,
    };
  });
}

const SCENARIOS: Array<{ name: string; facts: InstallationHealthFacts }> = [
  {
    name: "a migration failed, ClickHouse's disk nearly full, an update out",
    facts: quickstartFacts({
      migrations: {
        pending: 2,
        failure: { name: "AddColumns1809110968240", reason: "x", at: EARLIER },
      },
      clickhouseDisks: [
        { name: "default", freeInBytes: 5 * GB, totalInBytes: 100 * GB },
      ],
      version: {
        current: "18.4.0",
        latest: "18.4.2",
        isUpdateAvailable: true,
        isUpdateCheckDisabled: false,
      },
    }),
  },
  {
    name: "a migration still running",
    facts: quickstartFacts({ migrations: { pending: 1, failure: null } }),
  },
  {
    name: "an upgrade that failed in a migration",
    facts: quickstartFacts({
      version: {
        current: "18.3.0",
        latest: "18.4.0",
        isUpdateAvailable: true,
        isUpdateCheckDisabled: false,
      },
      migrations: { pending: 3, failure: null },
      upgrade: {
        targetVersion: "18.4.0",
        state: InstallationHealthUpgradeState.Failed,
        migrationName: "AddFooIndex1809270000000",
        reason: 'relation "Foo" does not exist',
        failedAt: EARLIER,
      },
    }),
  },
  {
    name: "an upgrade that went silent",
    facts: quickstartFacts({
      version: {
        current: "18.3.0",
        latest: "18.4.0",
        isUpdateAvailable: true,
        isUpdateCheckDisabled: false,
      },
      migrations: { pending: 3, failure: null },
      upgrade: {
        targetVersion: "18.4.0",
        state: InstallationHealthUpgradeState.Stopped,
        migrationName: "",
        reason: "",
        failedAt: null,
        silentForMs: 30 * MINUTE,
      },
    }),
  },
  {
    name: "PostgreSQL near its connections, its pool waiting and its disk nearly full, PostgreSQL near its end of life, settings shipped, probes behind and Twilio refused",
    facts: quickstartFacts({
      postgresHealth: {
        totalConnections: 95,
        maxConnections: 100,
        disk: {
          sizeBytes: 100 * GB,
          source: PostgresVolumeSource.External,
          databasesBytes: 85 * GB,
          walBytes: 7 * GB,
        },
      },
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
      datastoreVersions: { postgres: "15.10", readOn: "2027-06-01" },
      twilioCallbacks: {
        kinds: [
          {
            kind: TwilioCallbackKey.Keypad,
            refused: 1,
            lastRefusedAt: minutesBefore(90),
            lastRefusalReason: "It carries no X-Twilio-Signature header.",
            lastAcceptedAt: null,
          },
        ],
        unanswered: {
          sms: 12,
          calls: 0,
          newestUnansweredAt: minutesBefore(30),
          newestAnsweredAt: null,
        },
        isOnCallCallsInUse: true,
        readAt: EARLIER,
      },
    }),
  },
  {
    name: "every key and password the one shipped, the inbound email secret missing, development mode on",
    facts: quickstartFacts({
      runtimeConfig: {
        isEncryptionSecretShipped: true,
        isRegisterProbeKeyShipped: true,
        isClusterKeyShipped: true,
        shippedDatastorePasswords: [
          "DATABASE_PASSWORD",
          "CLICKHOUSE_PASSWORD",
          "REDIS_PASSWORD",
        ],
        isInboundEmailSecretMissing: true,
        isDevelopment: true,
        invalidEnvVars: ["DATABASE_PORT"],
      },
    }),
  },
  {
    name: "the data written with another ENCRYPTION_SECRET",
    facts: quickstartFacts({
      runtimeConfig: { encryptionKeyCheck: "mismatch" },
    }),
  },
  {
    name: "TLS verification off, a certificate authority expired, a proxy that inspects TLS",
    facts: quickstartFacts({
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
    }),
  },
  {
    name: "a certificate authority file it could not read",
    facts: quickstartFacts({
      runtimeConfig: {
        trustedCaCertificates: {
          certificates: [],
          problem: "unreadable",
          reason: "ENOENT",
        },
      },
    }),
  },
  {
    name: "every datastore refusing its password",
    facts: quickstartFacts({
      isPostgresConnected: false,
      isClickhouseConnected: false,
      isValkeyConnected: false,
      migrations: null,
      datastoreErrors: [
        InstallationHealthCheck.Postgres,
        InstallationHealthCheck.Clickhouse,
        InstallationHealthCheck.Valkey,
      ].map((check: InstallationHealthCheck) => {
        return {
          check: check,
          kind: InstallationHealthDatastoreErrorKind.Authentication,
          error: "it refused the password",
        };
      }),
    }),
  },
  {
    name: "every datastore's address not found",
    facts: quickstartFacts({
      isPostgresConnected: false,
      isClickhouseConnected: false,
      isValkeyConnected: false,
      migrations: null,
      datastoreErrors: [
        InstallationHealthCheck.Postgres,
        InstallationHealthCheck.Clickhouse,
        InstallationHealthCheck.Valkey,
      ].map((check: InstallationHealthCheck) => {
        return {
          check: check,
          kind: InstallationHealthDatastoreErrorKind.HostNotFound,
          error: "getaddrinfo ENOTFOUND",
        };
      }),
    }),
  },
  {
    name: "Valkey with no memory limit, evicting, ClickHouse pushing back",
    facts: quickstartFacts({
      valkeyHealth: {
        maxMemoryPolicy: "allkeys-lru",
        usedMemoryInBytes: 900 * 1000 * 1000,
        maxMemoryInBytes: 0,
        evictedKeys: 12,
        rdbLastBgsaveStatus: "err",
      },
      clickhouseHealth: { isInsertBackpressureActive: true },
    }),
  },
  {
    name: "no server works the queues",
    facts: quickstartFacts({
      queues: queuesWith({
        Worker: { workers: 0, waiting: 40 },
        WorkerCritical: { workers: 0, waiting: 3 },
        Telemetry: { workers: 0, waiting: 12 },
      }),
      queueWorkers: {
        installKind: QUICKSTART,
        queuesWorkedHere: [],
        workerDeployment: null,
        hasTelemetryWriters: false,
      },
    }),
  },
  {
    name: "a queue far behind",
    facts: quickstartFacts({
      queues: queuesWith({ Worker: { waiting: QUEUE_BACKLOG_LIMIT + 1 } }),
      queueWaits: [{ queue: "Worker", oldestWaitingMs: 20 * MINUTE }],
      queueJobsRunBy: QueueJobsRunBy.App,
      queueWorkers: {
        installKind: QUICKSTART,
        queuesWorkedHere: ["Worker"],
        workerDeployment: null,
        hasTelemetryWriters: false,
      },
    }),
  },
  {
    name: "the app crashing, out of memory, two releases and two ENCRYPTION_SECRETs side by side",
    facts: quickstartFacts({
      processes: {
        checkedAt: EARLIER,
        installKind: QUICKSTART,
        running: [
          app({
            version: "18.3.0",
            samples: [1, 2, 3].map(() => {
              return { heapPercent: 95, longestStallMs: 1500 };
            }),
            config: {
              isTlsVerifyDisabled: false,
              isEncryptionSecretShipped: false,
              isDevelopment: false,
              invalidEnvVars: [],
              fingerprints: { ENCRYPTION_SECRET: "0123456789abcdef" },
            },
          }),
          app({
            bootId: "app-other",
            hostname: "8c1e5d2f4a6b",
            config: {
              isTlsVerifyDisabled: false,
              isEncryptionSecretShipped: false,
              isDevelopment: false,
              invalidEnvVars: [],
              fingerprints: { ENCRYPTION_SECRET: "fedcba9876543210" },
            },
          }),
        ],
        ended: [
          ...restarts(
            ProcessEnd.Crashed,
            "Error: connect ECONNREFUSED 172.18.0.3:5432",
            null,
          ),
          ...restarts(ProcessEnd.Unclean, null, 97),
        ],
        missingRoles: [
          {
            role: "all",
            lastReportedAt: minutesBefore(20),
            hostnames: ["1a2b3c4d5e6f"],
          },
        ],
      },
    }),
  },
  {
    name: "probe-1 a release behind",
    facts: quickstartFacts({
      globalProbeReleases: {
        checkedAt: EARLIER,
        installKind: QUICKSTART,
        probes: [{ probeId: "probe-1", name: "Probe-1", version: "18.3.2" }],
      },
    }),
  },
];

/*
 * A fix, filled in, without what the facts gave it: a host the check
 * reached (slack.com), a probe's name. What OneUptime chose for the install,
 * such as a setting's name, stays.
 */
function withoutWhatTheFactsSaid(data: {
  text: string | null;
  finding: InstallationHealthFinding | undefined;
  facts: InstallationHealthFacts;
}): string {
  const facts: string = JSON.stringify(data.facts);
  let text: string = String(data.text || "");

  for (const value of Object.values(data.finding?.values || {})) {
    if (
      value.length > 2 &&
      facts.includes(JSON.stringify(value).slice(1, -1))
    ) {
      text = text.split(value).join("<from the facts>");
    }
  }

  return text;
}

function answerOf(facts: InstallationHealthFacts): InstallationHealthAnswer {
  return InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: EARLIER,
  });
}

describe("the findings a quickstart in trouble raises", () => {
  test.each(SCENARIOS)(
    "$name: each fix, filled in, names none of what the quickstart does not have",
    ({ facts }: { facts: InstallationHealthFacts }) => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(facts);

      expect(findings.length).toBeGreaterThan(0);

      for (const finding of findings) {
        expect({
          id: finding.id,
          names: namesWhatTheQuickstartLacks(
            withoutWhatTheFactsSaid({
              text: finding.fixSentence,
              finding: finding,
              facts: facts,
            }),
          ),
          unfilled: String(finding.fixSentence || "").includes("{{"),
        }).toEqual({ id: finding.id, names: null, unfilled: false });

        for (const setting of settingsNamedIn(finding.fixSentence || "")) {
          expect({
            id: finding.id,
            setting,
            read:
              isReadFromDotEnv(setting) ||
              Boolean(NAMED_BUT_NOT_READ_FROM_DOT_ENV[setting]),
          }).toEqual({ id: finding.id, setting, read: true });
        }
      }
    },
  );

  test("the answer says it is worded for the quickstart", () => {
    expect(answerOf(SCENARIOS[0]!.facts).installKind).toBe(QUICKSTART);
  });
});

describe("what the quickstart's doctor prints of them", () => {
  const doctor: {
    serverFindingsOf: (
      response: unknown,
      publicUrl: string | null,
    ) => Array<{
      id?: string;
      level: string;
      message: string;
      fix: string | null;
    }>;
  } = requireScript("Scripts/Install/QuickstartDoctor.js");

  test.each(SCENARIOS)(
    "$name: the doctor prints the server's fix, which names none of what the quickstart does not have",
    ({ facts }: { facts: InstallationHealthFacts }) => {
      const answer: InstallationHealthAnswer = answerOf(facts);
      const printed: Array<{
        id?: string;
        level: string;
        message: string;
        fix: string | null;
      }> = doctor.serverFindingsOf(
        { status: 200, json: JSON.parse(JSON.stringify(answer)) },
        "https://oneuptime.example.com",
      );

      expect(printed.length).toBeGreaterThan(0);

      for (const line of printed) {
        expect({
          id: line.id,
          names: namesWhatTheQuickstartLacks(
            withoutWhatTheFactsSaid({
              text: line.fix,
              finding: answer.findings.find(
                (finding: InstallationHealthFinding): boolean => {
                  return finding.id === line.id;
                },
              ),
              facts: facts,
            }),
          ),
        }).toEqual({ id: line.id, names: null });
      }

      // Each finding's fix as the server worded it.
      for (const finding of answer.findings) {
        if (
          !finding.fixSentence ||
          finding.level === InstallationHealthLevel.Info
        ) {
          continue;
        }

        expect({
          id: finding.id,
          printed: printed.some(
            (line: { id?: string; fix: string | null }): boolean => {
              return (
                line.id === finding.id &&
                String(line.fix || "").startsWith(finding.fixSentence!)
              );
            },
          ),
        }).toEqual({ id: finding.id, printed: true });
      }
    },
  );
});

/*
 * THE CAPACITY PAGE AND ITS EMAIL ON THE QUICKSTART (#13405): each setting
 * a capacity check names, filled in as they fill it, says the .env beside
 * compose.quickstart.yml and the step that applies it, and none of what
 * the quickstart does not have.
 */
describe("each setting the Capacity page and its email name on the quickstart", () => {
  test.each(Object.values(InstanceCapacitySetting))(
    "%s, filled in, names none of what the quickstart does not have, and only settings .env hands on",
    (setting: InstanceCapacitySetting) => {
      const sentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(setting, QUICKSTART);
      const text: string = fillTemplate(sentence.template, sentence.slots);
      const settings: Array<string> = settingsNamedIn(text);

      expect({
        setting,
        names: namesWhatTheQuickstartLacks(text),
        unfilled: text.includes("{{"),
      }).toEqual({ setting, names: null, unfilled: false });

      for (const name of settings) {
        expect({
          setting,
          name,
          read:
            isReadFromDotEnv(name) ||
            Boolean(NAMED_BUT_NOT_READ_FROM_DOT_ENV[name]),
        }).toEqual({ setting, name, read: true });
      }

      // A setting to change: where it is, and the step that applies it.
      expect({
        setting,
        saysWhereAndHow:
          settings.length === 0 ||
          (text.includes(".env beside compose.quickstart.yml") &&
            text.includes("docker compose -f compose.quickstart.yml up -d")),
      }).toEqual({ setting, saysWhereAndHow: true });
    },
  );
});
