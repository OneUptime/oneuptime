import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  CLICKHOUSE_DISK_FIX_FREE_PERCENT,
  CLICKHOUSE_DISK_WARN_FREE_PERCENT,
  CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT,
  CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT,
  CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT,
  ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS,
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_SECONDS,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  INSTALLATION_HEALTH_PROCESS_CONFIG_WORDS,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
  INSTALLATION_HEALTH_UNCHECKED_FIX,
  INSTALLATION_HEALTH_UNCHECKED_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthClickhouseSnapshot,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthPostgresSnapshot,
  InstallationHealthProduct,
  InstallationHealthProducts,
  InstallationHealthUnchecked,
  InstallationHealthUncheckedReason,
  POSTGRES_BLOCKED_QUERIES_FIX_COUNT,
  POSTGRES_CONNECTIONS_FIX_PERCENT,
  POSTGRES_CONNECTIONS_WARN_PERCENT,
  POSTGRES_WRAPAROUND_FIX_PERCENT,
  POSTGRES_WRAPAROUND_WARN_PERCENT,
  POSTGRES_XID_WRAPAROUND_LIMIT,
  QUEUE_BACKLOG_LIMIT,
  TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
  VALKEY_MEMORY_FIX_PERCENT,
  VALKEY_MEMORY_WARN_PERCENT,
  VALKEY_REJECTED_CONNECTIONS_FIX_COUNT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import {
  INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS,
  INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT,
} from "../../../Types/InstallationHealth/ValkeyFindings";
import ValkeyCountersUtil, {
  ValkeyCounterHistory,
  ValkeyCounterWindow,
} from "../../../Types/InstanceHealth/ValkeyCounters";
import {
  ClickhouseInsertRefusalCode,
  ClickhouseReplicasState,
} from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import { ClickhouseRetentionBacklog } from "../../../Types/AnalyticsDatabase/ClickhouseRetention";
import {
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
} from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import {
  MarkdownHeading,
  readMarkdownHeadings,
} from "../../../Utils/MarkdownHeadings";
import {
  ProcessConfig,
  ProcessRunning,
} from "../../../Types/InstallationHealth/ProcessHealth";
import InstallationHealthSetupReason, {
  INSTALLATION_HEALTH_SETUP_REASON_WORDS,
  MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH,
} from "../../../Types/InstallationHealth/InstallationHealthSetupReason";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";
import ProductKey, { PRODUCT_KEYS } from "../../../Types/Product/ProductKey";
import {
  SWITCHABLE_PRODUCTS,
  ServerProductOffReason,
  ServerProductsPreset,
  TELEMETRY_INGESTION_PRODUCTS,
  getOffByPreset,
} from "../../../Types/Product/ServerProducts";
import {
  ServerProductsAnswer,
  ServerProductsSource,
} from "../../../Types/Product/ServerProductsAnswer";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_STATUS_WORDS,
  ServerInstallKind,
  ServerSetupCheckId,
  ServerSetupChecklistAnswer,
  ServerSetupChoiceKind,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { InstallationHealthDatastoreErrorKind } from "../../../Types/InstallationHealth/DatastoreErrors";
import {
  INSTALLATION_HEALTH_POSTGRES_DISK_WORDS,
  PostgresVolumeSource,
} from "../../../Types/InstallationHealth/PostgresDisk";
import { INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX } from "../../../Types/InstanceCapacity/PgBouncerPools";
import fs from "fs";
import {
  BackupScriptOffsiteOutcome,
  BackupScriptRefusal,
} from "../../../Types/Backup/BackupScriptRun";
import UpdateAvailableHealthUtil, {
  INSTALLATION_HEALTH_BREAKING_CHANGES,
  InstallationHealthUpdate,
  MAX_UPDATE_DETAILS,
  UPDATE_BEHIND_DAYS,
  UpdateAvailableReason,
} from "../../../Types/InstallationHealth/UpdateAvailableHealth";
import { JSONObject } from "../../../Types/JSON";
import {
  UpdateState,
  UpdateStatus,
} from "../../../Types/UpdateCheck/UpdateStatus";
import path from "path";

/*
 * WHAT IS WRONG WITH THIS INSTALLATION, AS PURE RULES (#6826).
 *
 * The findings `npm run doctor`, diagnose.sh and the Admin Dashboard's
 * OneUptime Health overview print, from facts the server reads:
 *
 *   - a datastore that does not answer is something to fix;
 *   - a failed migration that is still pending is something to fix, and
 *     pending ones alone are worth a look;
 *   - ClickHouse's fullest disk under 10% free is something to fix, under
 *     20% worth a look;
 *   - a queue with a backlog, a global probe that is behind (#9488) and a
 *     newer release are worth a look;
 *   - the server setup checklist's open steps in its own words: required
 *     ones to fix, recommended ones worth a look, optional ones only when
 *     they fail.
 *
 * Worst first, each with its fix and where it is fixed.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";
const GB: number = 1000 * 1000 * 1000;

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

// One of the installation's own scripts, as `npm run doctor` runs it.
function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

function channel(
  name: ServerSendingChannel,
  state: ServerSendingState,
): ServerChannelStatus {
  return {
    channel: name,
    state: state,
    hasWorked: state === ServerSendingState.Working,
    lastWorkedAt: state === ServerSendingState.Working ? EARLIER : null,
    failingSince: state === ServerSendingState.Failing ? EARLIER : null,
    lastFailure:
      state === ServerSendingState.Failing ? "535 Authentication failed" : null,
    setUpProblem: null,
  };
}

function setupFacts(
  overrides: Partial<ServerSetupFacts> = {},
): ServerSetupFacts {
  return {
    isHttpsSetUp: true,
    areSignupsClosed: true,
    email: channel(ServerSendingChannel.Email, ServerSendingState.Working),
    sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
    call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
    emailSentThrough: "smtp.example.com",
    smsSentThrough: "Twilio",
    callSentThrough: "Twilio",
    globalProbes: { total: 1, reporting: 1 },
    updateChecks: {
      isDisabled: false,
      lastCheckedAt: EARLIER,
      lastFailure: null,
    },
    lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
    hasScheduledBackups: true,
    isBrowserPushSetUp: true,
    hasAiProvider: true,
    hasSingleSignOn: true,
    choices: { choices: {}, hiddenBy: {} },
    ...overrides,
  };
}

function checklist(
  overrides: Partial<ServerSetupFacts> = {},
): ServerSetupChecklistAnswer {
  return ServerSetupChecklistUtil.getAnswer({
    facts: setupFacts(overrides),
    readerUserId: null,
  });
}

// A server with nothing wrong.
function healthyFacts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [
      {
        name: "clickhouse default",
        freeInBytes: 80 * GB,
        totalInBytes: 100 * GB,
      },
    ],
    /*
     * A server works it, and its scheduled jobs are on time (#12927); none
     * of its jobs failed in the last hour (#12932).
     */
    queues: [
      {
        name: "Worker",
        waiting: 3,
        workers: 2,
        overdue: 0,
        failures: {
          lastFifteenMinutes: 0,
          lastHour: 0,
          lastAt: null,
          job: null,
          reason: null,
        },
      },
    ],
    ownChecks: { alertsLateSince: null, capacityLateSince: null },
    // Twilio's callbacks: none refused, and none waited for (#12940).
    twilioCallbacks: {
      kinds: [],
      unanswered: {
        sms: 0,
        calls: 0,
        newestUnansweredAt: null,
        newestAnsweredAt: null,
      },
      isOnCallCallsInUse: false,
      readAt: EARLIER,
    },
    // Every process read, and none restarting (#12763).
    processes: {
      checkedAt: EARLIER,
      installKind: "docker-compose",
      running: [],
      ended: [],
      missingRoles: [],
    },
    // Each scheduled job runs, and none keeps failing (#12929).
    scheduledJobs: { notRunning: [], failing: [], skipped: [] },
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: checklist(),
    // Its global Runner heartbeated a minute before the look (#12963).
    globalRunners: {
      runners: [
        {
          id: "runner-1",
          name: "Global Runner",
          lastAlive: EARLIER,
          markedOfflineAt: null,
        },
      ],
      silentBefore: "2026-11-10T09:26:00.000Z",
    },
    ...overrides,
  };
}

function ids(findings: Array<InstallationHealthFinding>): Array<string> {
  return findings.map((finding: InstallationHealthFinding): string => {
    return finding.id;
  });
}

function only(facts: InstallationHealthFacts): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.evaluate(facts);

  expect(findings).toHaveLength(1);

  return findings[0]!;
}

describe("a healthy server", () => {
  test("has nothing to say", () => {
    expect(InstallationHealthUtil.evaluate(healthyFacts())).toEqual([]);
  });

  test("its answer says what was looked at, the version, and when", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts(),
      addressProof: "nonce.signature",
      checkedAt: EARLIER,
    });

    expect(answer).toEqual({
      findings: [],
      checked: Object.values(InstallationHealthCheck),
      // Every check ran (#12759).
      unchecked: [],
      version: healthyFacts().version,
      // A reader that did not ask for the products says nothing of them.
      products: null,
      addressProof: "nonce.signature",
      checkedAt: EARLIER,
      // A reader that did not say how the server was installed (#12793).
      installKind: ServerInstallKind.Unknown,
    });
  });

  // #12897: for npm start, which schedules npm run backup unless they are on.
  test("its answer says whether the Enterprise Edition's scheduled backups are on, when it was asked", () => {
    for (const isOn of [true, false, null]) {
      expect(
        InstallationHealthUtil.getAnswer({
          facts: healthyFacts({ areScheduledBackupsOn: isOn }),
          addressProof: null,
          checkedAt: EARLIER,
        }).areScheduledBackupsOn,
      ).toBe(isOn);
    }

    expect(
      "areScheduledBackupsOn" in
        JSON.parse(
          JSON.stringify(
            InstallationHealthUtil.getAnswer({
              facts: healthyFacts(),
              addressProof: null,
              checkedAt: EARLIER,
            }),
          ),
        ),
    ).toBe(false);
  });
});

/*
 * #7481: which products the server switches off, for `npm run doctor` -
 * facts, not findings - from what Admin Dashboard > Settings > Products
 * reads.
 */
describe("the products switched off on the server", () => {
  function productsAnswer(
    overrides: Partial<ServerProductsAnswer> = {},
  ): ServerProductsAnswer {
    return {
      off: {},
      switchedOff: [],
      preset: ServerProductsPreset.Everything,
      source: ServerProductsSource.StartingValue,
      startingValue: "",
      startingValueUnknownNames: [],
      isTelemetryIngestionStopped: false,
      shouldSuggestStoppingIngestion: false,
      changedAt: null,
      ...overrides,
    };
  }

  function productsOf(
    answer: ServerProductsAnswer,
  ): InstallationHealthProducts {
    const products: InstallationHealthProducts | null =
      InstallationHealthUtil.getAnswer({
        facts: healthyFacts({ serverProducts: answer }),
        addressProof: null,
        checkedAt: EARLIER,
      }).products;

    expect(products).not.toBe(null);

    return products!;
  }

  function titles(products: Array<InstallationHealthProduct>): Array<string> {
    return products.map((product: InstallationHealthProduct): string => {
      return product.title;
    });
  }

  test("every product on: all of them counted, the Everything preset, nothing off", () => {
    expect(productsOf(productsAnswer())).toEqual({
      switchableCount: SWITCHABLE_PRODUCTS.length,
      onCount: SWITCHABLE_PRODUCTS.length,
      preset: ServerProductsPreset.Everything,
      presetTitle: "Everything",
      source: ServerProductsSource.StartingValue,
      switchedOff: [],
      unknownNames: [],
      isTelemetryIngestionStopped: false,
      offByIngestion: [],
      shouldSuggestStoppingIngestion: false,
    });
  });

  test("a preset an admin saved: its English name, how many are on, and the rest by name in the menu's order", () => {
    const off: Array<ProductKey> = getOffByPreset(
      ServerProductsPreset.MonitoringAndStatusPages,
    );
    const products: InstallationHealthProducts = productsOf(
      productsAnswer({
        switchedOff: [...off].reverse(),
        preset: ServerProductsPreset.MonitoringAndStatusPages,
        source: ServerProductsSource.Saved,
      }),
    );

    expect(products.onCount).toBe(5);
    expect(products.switchableCount).toBe(SWITCHABLE_PRODUCTS.length);
    expect(products.presetTitle).toBe("Monitoring and status pages");
    expect(products.source).toBe(ServerProductsSource.Saved);
    expect(
      products.switchedOff.map((entry: InstallationHealthProduct) => {
        return entry.product;
      }),
    ).toEqual(off);
    expect(titles(products.switchedOff)).toContain("Logs");
  });

  test("a choice of one's own has no preset", () => {
    const products: InstallationHealthProducts = productsOf(
      productsAnswer({
        switchedOff: [ProductKey.Logs, ProductKey.Traces],
        preset: null,
      }),
    );

    expect(products.preset).toBe(null);
    expect(products.presetTitle).toBe(null);
    expect(products.onCount).toBe(SWITCHABLE_PRODUCTS.length - 2);
    expect(titles(products.switchedOff)).toEqual(["Logs", "Traces"]);
  });

  test("telemetry ingestion stopped: the products it turns off, by name, apart from what the switches say", () => {
    const off: ServerProductsAnswer["off"] = {};

    for (const product of TELEMETRY_INGESTION_PRODUCTS) {
      off[product] = ServerProductOffReason.TelemetryIngestionStopped;
    }

    const products: InstallationHealthProducts = productsOf(
      productsAnswer({ off: off, isTelemetryIngestionStopped: true }),
    );

    expect(products.isTelemetryIngestionStopped).toBe(true);
    expect(products.onCount).toBe(SWITCHABLE_PRODUCTS.length);
    expect(
      products.offByIngestion.map((entry: InstallationHealthProduct) => {
        return entry.product;
      }),
    ).toEqual(
      PRODUCT_KEYS.filter((product: ProductKey): boolean => {
        return TELEMETRY_INGESTION_PRODUCTS.includes(product);
      }),
    );
  });

  test("the names SERVER_PRODUCTS held that the server did not know, as many and as long as a line takes, with no control character", () => {
    const products: InstallationHealthProducts = productsOf(
      productsAnswer({
        startingValueUnknownNames: [
          "monitor",
          "status\u001b[31mpages",
          "x".repeat(200),
          ...Array.from({ length: 20 }, (_value: unknown, index: number) => {
            return `name-${index}`;
          }),
        ],
      }),
    );

    expect(products.unknownNames.length).toBe(10);
    expect(products.unknownNames[0]).toBe("monitor");
    expect(products.unknownNames[1]).toBe("status[31mpages");
    expect(products.unknownNames[2]).toBe("x".repeat(60));
  });

  test("SERVER_PRODUCTS itself, and who saved the page when, are not in the answer: it carries no setting's value", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        serverProducts: productsAnswer({
          startingValue: "monitors, incidents, typo-product",
          startingValueUnknownNames: ["typo-product"],
          changedAt: EARLIER,
        }),
      }),
      addressProof: null,
      checkedAt: "2026-11-18T10:00:00.000Z",
    });
    const json: string = JSON.stringify(answer.products);

    expect(json).not.toContain("monitors, incidents");
    expect(json).not.toContain(EARLIER);
    expect(answer.products!.unknownNames).toEqual(["typo-product"]);
  });

  test("the suggestion to stop ingestion is passed on", () => {
    expect(
      productsOf(productsAnswer({ shouldSuggestStoppingIngestion: true }))
        .shouldSuggestStoppingIngestion,
    ).toBe(true);
  });

  test("they are no finding: a choice is not a fault", () => {
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({
          serverProducts: productsAnswer({
            switchedOff: getOffByPreset(
              ServerProductsPreset.MonitoringAndStatusPages,
            ),
            preset: ServerProductsPreset.MonitoringAndStatusPages,
          }),
        }),
      ),
    ).toEqual([]);
  });

  test("read back: round-trips, and an older server's answer has none", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        serverProducts: productsAnswer({
          switchedOff: getOffByPreset(ServerProductsPreset.IncidentResponse),
          preset: ServerProductsPreset.IncidentResponse,
          startingValueUnknownNames: ["monitor"],
        }),
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
    expect(InstallationHealthUtil.parseAnswer({ findings: [] })!.products).toBe(
      null,
    );
  });

  /*
   * `npm run doctor` (Scripts/Install/Doctor.js) reads this answer as the
   * server sends it: the real one, through JSON, prints the lines its own
   * tests stand in for.
   */
  test("npm run doctor reads them as the server sends them", () => {
    const doctor: {
      productsFindings: (
        products: unknown,
        publicUrl: string | null,
      ) => Array<{ level: string; message: string }>;
    } = requireScript("Scripts/Install/Doctor.js");
    const sent: (answer: ServerProductsAnswer) => unknown = (
      answer: ServerProductsAnswer,
    ): unknown => {
      return JSON.parse(
        JSON.stringify(
          InstallationHealthUtil.getAnswer({
            facts: healthyFacts({ serverProducts: answer }),
            addressProof: null,
            checkedAt: EARLIER,
          }),
        ),
      )["products"];
    };

    expect(
      doctor.productsFindings(
        sent(
          productsAnswer({
            switchedOff: getOffByPreset(
              ServerProductsPreset.MonitoringAndStatusPages,
            ),
            preset: ServerProductsPreset.MonitoringAndStatusPages,
            source: ServerProductsSource.Saved,
          }),
        ),
        "https://oneuptime.example.com",
      ),
    ).toEqual([
      expect.objectContaining({
        level: "note",
        message: `Products: Monitoring and status pages (5 of ${SWITCHABLE_PRODUCTS.length} on), set in the Admin Dashboard at https://oneuptime.example.com/admin/settings/products.`,
      }),
    ]);

    const off: ServerProductsAnswer["off"] = {};

    for (const product of TELEMETRY_INGESTION_PRODUCTS) {
      off[product] = ServerProductOffReason.TelemetryIngestionStopped;
    }

    expect(
      doctor
        .productsFindings(
          sent(
            productsAnswer({
              off: off,
              isTelemetryIngestionStopped: true,
              startingValueUnknownNames: ["monitor"],
            }),
          ),
          null,
        )
        .map((entry: { level: string; message: string }): string => {
          return `${entry.level}: ${entry.message}`;
        }),
    ).toEqual([
      "ok: Products: every product is switched on.",
      "warn: SERVER_PRODUCTS in config.env names what OneUptime does not know, so it left it out: monitor.",
      "note: Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so Logs, Metrics, Traces, Profiles and Exceptions are off for every project.",
    ]);
  });

  test("read back: what is not a product, a preset or a source is left out, and the counts are the reader's own", () => {
    expect(
      InstallationHealthUtil.parseProducts({
        switchableCount: 9999,
        onCount: -4,
        preset: "nonsense",
        source: "nonsense",
        switchedOff: [
          { product: "logs", title: "<b>Logs</b>" },
          { product: "nonsense", title: "Nonsense" },
          { product: "logs" },
          "traces",
        ],
        unknownNames: "monitor",
        isTelemetryIngestionStopped: "yes",
        offByIngestion: null,
      }),
    ).toEqual({
      switchableCount: SWITCHABLE_PRODUCTS.length,
      onCount: SWITCHABLE_PRODUCTS.length - 1,
      preset: null,
      presetTitle: null,
      source: ServerProductsSource.StartingValue,
      switchedOff: [{ product: ProductKey.Logs, title: "Logs" }],
      unknownNames: [],
      isTelemetryIngestionStopped: false,
      offByIngestion: [],
      shouldSuggestStoppingIngestion: false,
    });
  });
});

describe("the datastores", () => {
  test.each([
    [
      "PostgreSQL",
      { isPostgresConnected: false },
      InstallationHealthFindingId.Postgres,
    ],
    [
      "ClickHouse",
      { isClickhouseConnected: false },
      InstallationHealthFindingId.Clickhouse,
    ],
    [
      "Valkey",
      { isValkeyConnected: false },
      InstallationHealthFindingId.Valkey,
    ],
  ])(
    "%s not answering is something to fix, with what stops and where to look",
    (
      title: string,
      overrides: Partial<InstallationHealthFacts>,
      id: InstallationHealthFindingId,
    ) => {
      const finding: InstallationHealthFinding = only(healthyFacts(overrides));

      expect(finding.id).toBe(id);
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.title).toBe(title);
      expect(finding.sentence).toBe(INSTALLATION_HEALTH_WORDS[id].words);
      expect(finding.sentence).toContain(`${title} does not answer`);
      expect(finding.fixSentence).toBe(
        `Check that ${title} is running, and read its log for the reason.`,
      );
    },
  );

  /*
   * #12760: a datastore that takes connections and hangs held every read
   * of it for as long as its client lets it. Its ping now has a deadline,
   * and one past it is something to fix, said as too slow: starting it is
   * no fix.
   */
  test.each([
    [
      "PostgreSQL",
      { isPostgresConnected: false },
      InstallationHealthCheck.Postgres,
      InstallationHealthFindingId.Postgres,
    ],
    [
      "ClickHouse",
      { isClickhouseConnected: false },
      InstallationHealthCheck.Clickhouse,
      InstallationHealthFindingId.Clickhouse,
    ],
    [
      "Valkey",
      { isValkeyConnected: false },
      InstallationHealthCheck.Valkey,
      InstallationHealthFindingId.Valkey,
    ],
    [
      "Queue Valkey",
      { isQueueValkeySeparate: true, isQueueValkeyConnected: false },
      InstallationHealthCheck.QueueValkey,
      InstallationHealthFindingId.QueueValkey,
    ],
  ])(
    "%s that did not answer its ping in time is something to fix, said as too slow",
    (
      title: string,
      overrides: Partial<InstallationHealthFacts>,
      check: InstallationHealthCheck,
      id: InstallationHealthFindingId,
    ) => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          ...overrides,
          slowPings: [{ check: check, seconds: 3 }],
        }),
      );

      expect(finding.id).toBe(id);
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.title).toBe(title);
      expect(finding.sentence).toBe(
        `${title} took more than 3 seconds to answer a ping.`,
      );
      expect(finding.fixSentence).toBe(
        `Check that ${title} is not overloaded or stuck, and read its log for the reason.`,
      );
      // The seconds, in the reader's plural on the card.
      expect(finding.plurals).toEqual({
        seconds: { count: 3, ...INSTALLATION_HEALTH_SECONDS },
      });
    },
  );

  test("a datastore down for another reason is still said as down, while another was too slow", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          isClickhouseConnected: false,
          isValkeyConnected: false,
          slowPings: [
            { check: InstallationHealthCheck.Clickhouse, seconds: 3 },
          ],
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.sentence;
      }),
    ).toEqual([
      "ClickHouse took more than 3 seconds to answer a ping.",
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.Valkey].words,
    ]);
  });

  test("PostgreSQL down: the checklist could not be read, and nothing is said about it", () => {
    expect(
      ids(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            isPostgresConnected: false,
            migrations: null,
            serverSetup: null,
          }),
        ),
      ),
    ).toEqual([InstallationHealthFindingId.Postgres]);
  });
});

describe("the migrations", () => {
  test("one that failed and is still pending: its name, when and why, and the fix", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        migrations: {
          pending: 2,
          failure: {
            name: "AddMonitorColumns1809110968240",
            reason: 'column "x" already exists',
            at: EARLIER,
          },
        },
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      'The database migration AddMonitorColumns1809110968240 failed on 2026-11-10 09:30 UTC: column "x" already exists',
    );
    expect(finding.fixSentence).toContain("restart OneUptime");
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.migrations);
  });

  test("pending without a failure is worth a look: they run while OneUptime starts", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({ migrations: { pending: 3, failure: null } }),
    );

    expect(finding.id).toBe(InstallationHealthFindingId.MigrationsPending);
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "Database migrations are still running: 3 left. They run while OneUptime starts.",
    );
  });

  test("none pending says nothing, even with an old failure on record", () => {
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({
          migrations: {
            pending: 0,
            failure: { name: "Old", reason: "x", at: EARLIER },
          },
        }),
      ),
    ).toEqual([]);
  });
});

describe("ClickHouse's disk", () => {
  function withFree(freePercent: number): InstallationHealthFacts {
    return healthyFacts({
      clickhouseDisks: [
        { name: "roomy", freeInBytes: 90 * GB, totalInBytes: 100 * GB },
        {
          name: "clickhouse default",
          freeInBytes: freePercent * GB,
          totalInBytes: 100 * GB,
        },
      ],
    });
  }

  test(`at ${CLICKHOUSE_DISK_WARN_FREE_PERCENT}% free and above says nothing`, () => {
    expect(
      InstallationHealthUtil.evaluate(
        withFree(CLICKHOUSE_DISK_WARN_FREE_PERCENT),
      ),
    ).toEqual([]);
  });

  test(`under ${CLICKHOUSE_DISK_WARN_FREE_PERCENT}% free is worth a look, naming the fullest disk, not a roomy one`, () => {
    const finding: InstallationHealthFinding = only(withFree(15));

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "ClickHouse's disk clickhouse default has 15\u00A0GB free of 100\u00A0GB. When it fills, ClickHouse stops saving telemetry.",
    );
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);
  });

  test(`under ${CLICKHOUSE_DISK_FIX_FREE_PERCENT}% free is something to fix`, () => {
    expect(only(withFree(5)).level).toBe(InstallationHealthLevel.Fix);
  });

  /*
   * #12845: on Docker Compose, Docker keeps the images of earlier releases
   * on the same disk, so removing them comes before growing the disk or
   * keeping less telemetry; a server that cannot tell how it was installed
   * names that step for Docker Compose.
   */
  test("on Docker Compose the fix removes the images of earlier releases first; on Kubernetes it does not", () => {
    const fixOn: (installKind: ServerInstallKind) => string | null = (
      installKind: ServerInstallKind,
    ): string | null => {
      return only({ ...withFree(5), installKind: installKind }).fixSentence;
    };

    expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
      "Run npm run cleanup on the server first: it removes the images of earlier OneUptime releases that no container uses, and Docker usually keeps its images on ClickHouse's disk. If that frees too little, grow the disk of the server Docker Compose runs on: ClickHouse keeps its data in the clickhouse volume there. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.",
    );
    expect(fixOn(ServerInstallKind.Kubernetes)).not.toContain(
      "npm run cleanup",
    );
    expect(fixOn(ServerInstallKind.Unknown)).toContain(
      "On Docker Compose, run npm run cleanup on the server first",
    );
  });

  test("the fix names the Helm value on Kubernetes, the server's disk on Docker Compose, and both ways when the server cannot tell (#12783)", () => {
    const fixOn: (installKind: ServerInstallKind | undefined) => string = (
      installKind: ServerInstallKind | undefined,
    ): string => {
      return only({
        ...withFree(5),
        serverSetup: checklist({ installKind }),
      }).fixSentence!;
    };

    expect(fixOn(ServerInstallKind.Kubernetes)).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
    );
    expect(fixOn(ServerInstallKind.Kubernetes)).toContain(
      "clickhouse.persistence.size",
    );
    expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
      INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose,
    );
    expect(fixOn(ServerInstallKind.DockerCompose)).toContain(
      "the server Docker Compose runs on",
    );

    const catalogue: string =
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ClickhouseDisk].fix;

    expect(fixOn(ServerInstallKind.Unknown)).toBe(catalogue);
    expect(fixOn(undefined)).toBe(catalogue);
    // A server whose setup checklist could not be read keeps it too.
    expect(only({ ...withFree(5), serverSetup: null }).fixSentence).toBe(
      catalogue,
    );
  });

  test("a disk with no size is left out", () => {
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({
          clickhouseDisks: [{ name: "x", freeInBytes: 0, totalInBytes: 0 }],
        }),
      ),
    ).toEqual([]);
  });

  describe("when it fills (#12799)", () => {
    const FORECAST_NOW: number = Date.parse("2026-12-04T12:00:00.000Z");
    const DAY: number = 24 * 60 * 60 * 1000;

    // A 100 GB disk with `free` GB free, forecast to fill in `days`.
    const filling: (data: {
      name?: string;
      free: number;
      days: number;
    }) => InstallationHealthFacts["clickhouseDisks"][number] = (data: {
      name?: string;
      free: number;
      days: number;
    }): InstallationHealthFacts["clickhouseDisks"][number] => {
      return {
        name: data.name ?? "clickhouse default",
        freeInBytes: data.free * GB,
        totalInBytes: 100 * GB,
        forecast: {
          state: "days",
          days: data.days,
          perDay: (data.free * GB) / data.days,
          basis: InstanceCapacityForecastBasis.Partitions,
          fullAt: new Date(FORECAST_NOW + data.days * DAY).toISOString(),
        },
      };
    };

    test("a disk forecast to fill within two weeks is worth a look, however much is free: when, and at what rate", () => {
      const disk: InstallationHealthFacts["clickhouseDisks"][number] = filling({
        free: 60,
        days: 6,
      });
      const finding: InstallationHealthFinding = only(
        healthyFacts({ clickhouseDisks: [disk] }),
      );

      expect(finding.id).toBe(
        InstallationHealthFindingId.ClickhouseDiskForecast,
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.sentence).toBe(
        `ClickHouse's disk clickhouse default fills in about 6 days, around ${InstallationHealthUtil.formatTime(disk.forecast!.fullAt!)}, at 10\u00A0GB a day: it has 60\u00A0GB free of 100\u00A0GB. When it fills, ClickHouse stops saving telemetry.`,
      );
      // The Admin Dashboard writes the days in its reader's plural, and the day on their clock.
      expect(finding.plurals).toEqual({
        days: { one: "{{count}} day", other: "{{count}} days", count: 6 },
      });
      expect(finding.times).toEqual({ date: disk.forecast!.fullAt });
      expect(finding.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      );
      expect(finding.guidePath).toBe(
        INSTALLATION_HEALTH_GUIDES.clickhouseDiskForecast,
      );
    });

    test("within three days, or as short of room as the fullest disk's fix, it is something to fix", () => {
      expect(
        only(
          healthyFacts({ clickhouseDisks: [filling({ free: 60, days: 2.5 })] }),
        ).level,
      ).toBe(InstallationHealthLevel.Fix);
      expect(
        only(
          healthyFacts({ clickhouseDisks: [filling({ free: 5, days: 10 })] }),
        ).level,
      ).toBe(InstallationHealthLevel.Fix);
      // Less than a day still reads as about a day.
      expect(
        only(
          healthyFacts({ clickhouseDisks: [filling({ free: 1, days: 0.5 })] }),
        ).sentence,
      ).toContain("fills in about 1 day,");
    });

    test("one finding a disk: the fullest disk filling soon says when; another disk filling soon is its own finding", () => {
      // The fullest disk is the one filling: its forecast alone.
      expect(
        ids(
          InstallationHealthUtil.evaluate(
            healthyFacts({ clickhouseDisks: [filling({ free: 15, days: 6 })] }),
          ),
        ),
      ).toEqual([InstallationHealthFindingId.ClickhouseDiskForecast]);

      // The fullest is not growing, another fills in six days: both.
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            clickhouseDisks: [
              {
                name: "chi-0-0 default",
                freeInBytes: 15 * GB,
                totalInBytes: 100 * GB,
              },
              filling({ name: "chi-0-1 default", free: 60, days: 6 }),
            ],
          }),
        );

      expect(ids(findings).sort()).toEqual(
        [
          InstallationHealthFindingId.ClickhouseDisk,
          InstallationHealthFindingId.ClickhouseDiskForecast,
        ].sort(),
      );
    });

    test("the disk that fills soonest is named", () => {
      expect(
        only(
          healthyFacts({
            clickhouseDisks: [
              filling({ name: "chi-0-0 default", free: 60, days: 10 }),
              filling({ name: "chi-0-1 default", free: 60, days: 4 }),
            ],
          }),
        ).values["disk"],
      ).toBe("chi-0-1 default");
    });

    test("a disk filling later, not growing, too new to tell or not read says nothing", () => {
      const roomy: InstallationHealthFacts["clickhouseDisks"][number] = {
        name: "clickhouse default",
        freeInBytes: 60 * GB,
        totalInBytes: 100 * GB,
      };

      for (const forecast of [
        filling({ free: 60, days: 14 }).forecast,
        {
          state: "not-growing",
          perDay: 0,
          basis: InstanceCapacityForecastBasis.Samples,
        },
        { state: "not-enough-history", perDay: null, basis: null },
        // Days, with no day it fills on: a server from before it was kept.
        { state: "days", days: 6, perDay: null, basis: null },
        null,
        undefined,
      ] as Array<InstanceCapacityForecast | null | undefined>) {
        expect(
          InstallationHealthUtil.evaluate(
            healthyFacts({ clickhouseDisks: [{ ...roomy, forecast }] }),
          ),
        ).toEqual([]);
      }
    });

    test("the fix names the install's resize step, and keeping less telemetry", () => {
      const fixOn: (installKind: ServerInstallKind | undefined) => string = (
        installKind: ServerInstallKind | undefined,
      ): string => {
        return only(
          healthyFacts({
            clickhouseDisks: [filling({ free: 60, days: 6 })],
            serverSetup: checklist({ installKind }),
          }),
        ).fixSentence!;
      };

      expect(fixOn(ServerInstallKind.Kubernetes)).toBe(
        INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
      );
      expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
        INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose,
      );
      // Where the install cannot be told: this finding's own, with retention too.
      expect(fixOn(undefined)).toBe(
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseDiskForecast
        ].fix,
      );

      for (const installKind of [
        ServerInstallKind.Kubernetes,
        ServerInstallKind.DockerCompose,
        undefined,
      ]) {
        expect(fixOn(installKind)).toContain("lower its retention");
        expect(fixOn(installKind)).toContain("automatic pruning");
      }
    });

    test("its guide is the section of the ClickHouse Disk page that says how it fills", () => {
      const [page, anchor]: Array<string> =
        INSTALLATION_HEALTH_GUIDES.clickhouseDiskForecast.split("#");

      expect(page).toBe("/docs/self-hosted/clickhouse-disk");
      expect(
        readMarkdownHeadings(
          fs.readFileSync(
            path.join(
              REPOSITORY_ROOT,
              "packages/App/FeatureSet/Docs/Content/en/self-hosted/clickhouse-disk.md",
            ),
            "utf8",
          ),
        ).map((heading: MarkdownHeading): string => {
          return heading.anchor;
        }),
      ).toContain(anchor);
    });

    test("read back in a browser, the finding keeps its days and its day", () => {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: healthyFacts({
            clickhouseDisks: [filling({ free: 60, days: 6 })],
          }),
          addressProof: null,
          checkedAt: "2026-12-04T12:00:00.000Z",
        },
      );

      expect(
        InstallationHealthUtil.parseAnswer(
          JSON.parse(JSON.stringify(answer)) as unknown,
        )?.findings,
      ).toEqual(answer.findings);
    });
  });

  test("bytes as people read a disk", () => {
    expect(InstallationHealthUtil.formatBytes(512 * 1000 * 1000)).toBe(
      "512\u00A0MB",
    );
    expect(InstallationHealthUtil.formatBytes(8.44 * GB)).toBe("8.4\u00A0GB");
    expect(InstallationHealthUtil.formatBytes(120.4 * GB)).toBe("120\u00A0GB");
    expect(InstallationHealthUtil.formatBytes(-1)).toBe("0\u00A0MB");
  });
});

/*
 * PostgreSQL's disk (#12766): how full its volume is where the install
 * tells its size, a replication slot nothing uses keeping WAL on it, and a
 * write PostgreSQL refused for its disk.
 */
describe("PostgreSQL's disk", () => {
  const GI: number = 1024 * 1024 * 1024;
  const REFUSED: { at: string; error: string } = {
    at: "2026-11-10T09:28:00.000Z",
    error: 'could not extend file "base/16384/2619": No space left on device',
  };

  const findingOf: (
    facts: InstallationHealthFacts,
    id: string,
  ) => InstallationHealthFinding | undefined = (
    facts: InstallationHealthFacts,
    id: string,
  ): InstallationHealthFinding | undefined => {
    return InstallationHealthUtil.evaluate(facts).find(
      (finding: InstallationHealthFinding): boolean => {
        return finding.id === id;
      },
    );
  };

  const helmFacts: (
    usedBytes: number,
    overrides?: Partial<InstallationHealthFacts>,
  ) => InstallationHealthFacts = (
    usedBytes: number,
    overrides: Partial<InstallationHealthFacts> = {},
  ): InstallationHealthFacts => {
    return healthyFacts({
      postgresHealth: {
        disk: {
          sizeBytes: 25 * GI,
          source: PostgresVolumeSource.Chart,
          databasesBytes: usedBytes - GI,
          walBytes: GI,
        },
        idleSlot: null,
      },
      ...overrides,
    });
  };

  test("on Helm, 21Gi of a 25Gi volume is worth a look, naming the volume and the value to raise", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      helmFacts(21 * GI),
      InstallationHealthFindingId.PostgresDisk,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      title: "PostgreSQL disk",
      sentence:
        "PostgreSQL's volume is 84% full: 23\u00A0GB of 27\u00A0GB. When it fills, PostgreSQL refuses every write, and OneUptime stops working.",
      fixSentence:
        "Raise postgresql.primary.persistence.size in your Helm values and run helm upgrade: PostgreSQL's volume grows in place when its StorageClass allows volume expansion.",
    });
    expect(findingOf(helmFacts(23 * GI), "postgres-disk")?.level).toBe(
      InstallationHealthLevel.Fix,
    );
    expect(findingOf(helmFacts(19 * GI), "postgres-disk")).toBeUndefined();
  });

  test("a stock Docker Compose install, which tells no size, gets no second disk finding", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      installKind: ServerInstallKind.DockerCompose,
      postgresHealth: { disk: null, idleSlot: null },
    });

    expect(
      findingOf(facts, InstallationHealthFindingId.PostgresDisk),
    ).toBeUndefined();
  });

  test("a slot nothing uses keeping 2 GB of WAL is worth a look, naming it and the command that drops it", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      healthyFacts({
        postgresHealth: {
          disk: null,
          idleSlot: {
            name: "old_standby",
            type: "physical",
            retainedBytes: 2 * GB,
          },
        },
      }),
      InstallationHealthFindingId.PostgresSlotRetainingWal,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Warn,
      title: "PostgreSQL replication slot",
      sentence:
        "Replication slot old_standby, which nothing uses, keeps 2\u00A0GB of WAL on PostgreSQL's disk, and keeps more until it is used again or dropped.",
    });
    expect(finding?.fixSentence).toContain(
      "SELECT pg_drop_replication_slot('old_standby')",
    );
  });

  test("a slot keeping more WAL than the threshold is named in the disk's own finding, not twice", () => {
    const facts: InstallationHealthFacts = helmFacts(22 * GI);

    facts.postgresHealth!.idleSlot = {
      name: "old_standby",
      type: "physical",
      retainedBytes: 12 * GB,
    };

    const findings: Array<string> = ids(InstallationHealthUtil.evaluate(facts));
    const disk: InstallationHealthFinding | undefined = findingOf(
      facts,
      InstallationHealthFindingId.PostgresDisk,
    );

    expect(findings).not.toContain(
      InstallationHealthFindingId.PostgresSlotRetainingWal,
    );
    expect(disk?.level).toBe(InstallationHealthLevel.Fix);
    expect(disk?.sentence).toContain(
      "Replication slot old_standby, which nothing uses, keeps 12\u00A0GB of WAL on it.",
    );
    expect(disk?.fixSentence).toContain(
      "SELECT pg_drop_replication_slot('old_standby')",
    );
  });

  test("a write PostgreSQL refused for its disk is said while it answers, on any install", () => {
    const finding: InstallationHealthFinding | undefined = findingOf(
      healthyFacts({
        installKind: ServerInstallKind.DockerCompose,
        postgresDiskFullWrite: REFUSED,
      }),
      InstallationHealthFindingId.PostgresDisk,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Fix,
      sentence:
        'PostgreSQL refused a write of OneUptime\'s at 2026-11-10 09:28 UTC because its disk is full (could not extend file "base/16384/2619": No space left on device). While it is full, it refuses every write, and OneUptime stops working.',
    });
  });

  test("once it does not answer, its own finding says the disk stopped it, instead of the generic words", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      isPostgresConnected: false,
      postgresDiskFullWrite: REFUSED,
      datastoreErrors: [
        {
          check: InstallationHealthCheck.Postgres,
          kind: InstallationHealthDatastoreErrorKind.Refused,
          error: "connect ECONNREFUSED 10.0.0.5:5432",
        },
      ],
    });
    const finding: InstallationHealthFinding | undefined = findingOf(
      facts,
      InstallationHealthFindingId.Postgres,
    );

    expect(finding).toMatchObject({
      level: InstallationHealthLevel.Fix,
      title: "PostgreSQL",
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.stopped,
    });
    expect(finding?.sentence).toContain("2026-11-10 09:28 UTC");
    // Not said twice: the disk's own finding is for a PostgreSQL that answers.
    expect(
      findingOf(facts, InstallationHealthFindingId.PostgresDisk),
    ).toBeUndefined();

    // A wrong password is not what a full disk explains: its own words.
    facts.datastoreErrors![0]!.kind =
      InstallationHealthDatastoreErrorKind.Authentication;
    expect(
      findingOf(facts, InstallationHealthFindingId.Postgres)?.words,
    ).not.toBe(INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.stopped);
  });
});

describe("the queues", () => {
  test(`more than ${QUEUE_BACKLOG_LIMIT} waiting is worth a look, naming the queue furthest behind`, () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        queues: [
          { name: "Worker", waiting: 1500 },
          { name: "Telemetry", waiting: 40000 },
        ],
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "40000 jobs are waiting in the Telemetry queue, so the workers are behind.",
    );
  });

  test(`${QUEUE_BACKLOG_LIMIT} waiting is not a backlog`, () => {
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({
          queues: [{ name: "Worker", waiting: QUEUE_BACKLOG_LIMIT }],
        }),
      ),
    ).toEqual([]);
  });
});

/*
 * #9488: a global probe that is behind - its monitors checked later than
 * their interval - is worth a look, one finding a probe.
 */
describe("the global probes", () => {
  const PROBE_ONE: string = "11111111-1111-4111-8111-111111111111";
  const PROBE_TWO: string = "22222222-2222-4222-8222-222222222222";

  test("one behind is worth a look: its name, since when, and the settings that let it check more at once", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        globalProbesBehind: [
          { id: PROBE_ONE, name: "Probe-1", since: EARLIER },
        ],
      }),
    );

    expect(finding.id).toBe(
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_ONE}`,
    );
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Global probes");
    expect(finding.sentence).toBe(
      "Probe-1 is behind: since 2026-11-10 09:30 UTC, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
    );
    expect(finding.fixSentence).toContain("GLOBAL_PROBE_1_MONITORING_WORKERS");
    expect(finding.fixSentence).toContain("config.env");
    expect(finding.fixSentence).toContain("monitoringWorkers");
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.probeBehind);
  });

  test("each probe behind is a finding of its own, the one behind longest first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          globalProbesBehind: [
            {
              id: PROBE_TWO,
              name: "Probe-2",
              since: "2026-11-10T09:45:00.000Z",
            },
            { id: PROBE_ONE, name: "Probe-1", since: EARLIER },
          ],
        }),
      );

    expect(ids(findings)).toEqual([
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_ONE}`,
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_TWO}`,
    ]);
  });

  /*
   * #9499: a global probe behind on the network devices it polls is a
   * finding of its own, with the setting that lets it poll more at once.
   */
  test("one behind on its network devices says so, with the settings that let it poll more at once", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        globalProbesBehind: [
          {
            id: PROBE_ONE,
            name: "Probe-1",
            since: EARLIER,
            work: ProbeBehindWork.DevicePolls,
          },
        ],
      }),
    );

    expect(finding.id).toBe(
      `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${PROBE_ONE}`,
    );
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("Global probes");
    expect(finding.sentence).toBe(
      "Probe-1 is behind on its network devices: since 2026-11-10 09:30 UTC, they have waited more than a minute past their poll time, so they are polled less often than set.",
    );
    expect(finding.fixSentence).toContain(
      "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
    expect(finding.fixSentence).toContain("config.env");
    expect(finding.fixSentence).toContain("networkDevicePollConcurrency");
    expect(finding.fixSentence).not.toContain("MONITORING_WORKERS");
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.probeBehind);
  });

  test("a probe behind on both is two findings, its monitors' and its devices', the longest first; one from a reader that names no work is its monitors'", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          globalProbesBehind: [
            {
              id: PROBE_ONE,
              name: "Probe-1",
              since: "2026-11-10T09:45:00.000Z",
              work: ProbeBehindWork.MonitorChecks,
            },
            {
              id: PROBE_ONE,
              name: "Probe-1",
              since: EARLIER,
              work: ProbeBehindWork.DevicePolls,
            },
            {
              id: PROBE_TWO,
              name: "Probe-2",
              since: "2026-11-10T09:50:00.000Z",
            },
          ],
        }),
      );

    expect(ids(findings)).toEqual([
      `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${PROBE_ONE}`,
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_ONE}`,
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_TWO}`,
    ]);
  });

  test("none behind, or none read, says nothing", () => {
    expect(
      InstallationHealthUtil.evaluate(healthyFacts({ globalProbesBehind: [] })),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({ globalProbesBehind: null }),
      ),
    ).toEqual([]);
  });

  test("comes after what is to fix, with the other things worth a look", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          isValkeyConnected: false,
          queues: [{ name: "Worker", waiting: QUEUE_BACKLOG_LIMIT + 1 }],
          globalProbesBehind: [
            { id: PROBE_ONE, name: "Probe-1", since: EARLIER },
          ],
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.Valkey,
      InstallationHealthFindingId.QueueBacklog,
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE_ONE}`,
    ]);
  });

  test("the answer says the global probes were looked at, and the finding reads back in a browser", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        globalProbesBehind: [
          { id: PROBE_ONE, name: "Probe-1", since: EARLIER },
        ],
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    expect(answer.checked).toContain(InstallationHealthCheck.GlobalProbes);

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.findings).toEqual(answer.findings);
    expect(read!.checked).toContain(InstallationHealthCheck.GlobalProbes);
  });

  test("npm run doctor prints it with its fix and the Health page to see it on", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        globalProbesBehind: [
          { id: PROBE_ONE, name: "Probe-1", since: EARLIER },
        ],
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    const printed: Array<{
      level: string;
      message: string;
      fix: string | null;
    }> = doctor.serverFindings(
      { status: 200, json: JSON.parse(JSON.stringify(answer)) },
      "https://oneuptime.example.com",
    );

    const behind:
      | { level: string; message: string; fix: string | null }
      | undefined = printed.find((line: { message: string }) => {
      return line.message.startsWith("Global probes: Probe-1 is behind");
    });

    expect(behind?.level).toBe("warn");
    expect(behind?.fix).toContain("GLOBAL_PROBE_1_MONITORING_WORKERS");
    expect(behind?.fix).toContain(
      "https://oneuptime.example.com/admin/health/probes",
    );
  });
});

describe("the version", () => {
  test("a newer release is worth a look, with the upgrading guide", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        version: {
          current: "14.0.100",
          latest: "14.0.108",
          isUpdateAvailable: true,
          isUpdateCheckDisabled: false,
        },
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "This server runs OneUptime 14.0.100. 14.0.108 is out.",
    );
    expect(finding.fixSentence).toContain("npm run update");
    expect(finding.fixSentence).toContain("helm upgrade");
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.upgrading);
  });

  /*
   * #12885: how much a newer release matters, from what lies between this
   * version and the latest (UpdateAvailableHealth).
   */
  const NEWER: InstallationHealthFacts["version"] = {
    current: "18.0.0",
    latest: "18.4.0",
    isUpdateAvailable: true,
    isUpdateCheckDisabled: false,
  };

  const update: (
    overrides?: Partial<InstallationHealthUpdate>,
  ) => InstallationHealthUpdate = (
    overrides?: Partial<InstallationHealthUpdate>,
  ): InstallationHealthUpdate => {
    return {
      breakingChanges: [],
      breakingChangeCount: 0,
      areBreakingChangesKnown: true,
      isSecurityUpdate: false,
      newerSince: "2026-11-01T09:00:00.000Z",
      daysBehind: 9,
      ...(overrides || {}),
    };
  };

  test("a newer release with no breaking change is info: the overall status stays all right", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({ version: NEWER, update: update() }),
      );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Info);
    expect(findings[0]!.sentence).toBe(
      "This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
    );
    expect(findings[0]!.fixSentence).toContain("npm run update");
    expect(findings[0]!.details).toBeUndefined();
    // Nothing needs attention, so nothing is counted or to fix.
    expect(
      findings.filter((finding: InstallationHealthFinding): boolean => {
        return InstallationHealthUtil.needsAttention(finding);
      }),
    ).toEqual([]);
  });

  test("breaking changes in between are a warning that names each one, newest release first", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        version: NEWER,
        update: update({
          breakingChanges: [
            {
              version: "18.4.0",
              breakingChanges: [
                "Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
                "Helm: A stock install's pods request CPU and memory (#12133)",
              ],
            },
            {
              version: "18.1.0",
              breakingChanges: ["SSO: Sign-in needs the IdP's certificate"],
            },
          ],
          breakingChangeCount: 3,
        }),
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.sentence).toBe(
      "This server runs OneUptime 18.0.0. 18.4.0 is out, with 3 breaking changes in between. Read them before you update.",
    );
    expect(finding.plurals).toEqual({
      changes: { count: 3, ...INSTALLATION_HEALTH_BREAKING_CHANGES },
    });
    expect(finding.details).toEqual([
      "18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
      "18.4.0: Helm: A stock install's pods request CPU and memory (#12133)",
      "18.1.0: SSO: Sign-in needs the IdP's certificate",
    ]);
    expect(finding.guidePath).toBe(INSTALLATION_HEALTH_GUIDES.upgrading);
  });

  test("lists at most MAX_UPDATE_DETAILS of them, and counts them all", () => {
    const many: Array<string> = Array.from(
      { length: MAX_UPDATE_DETAILS + 5 },
      (_value: unknown, index: number): string => {
        return `Area: Change ${index + 1}`;
      },
    );
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        version: NEWER,
        update: update({
          breakingChanges: [{ version: "18.4.0", breakingChanges: many }],
          breakingChangeCount: many.length,
        }),
      }),
    );

    expect(finding.details).toHaveLength(MAX_UPDATE_DETAILS);
    expect(finding.sentence).toContain(`${many.length} breaking changes`);
  });

  test("a security advisory that affects this version is a warning, whatever lies in between", () => {
    expect(
      only(
        healthyFacts({
          version: NEWER,
          update: update({ isSecurityUpdate: true }),
        }),
      ),
    ).toMatchObject({
      level: InstallationHealthLevel.Warn,
      sentence:
        "A published security advisory affects OneUptime 18.0.0, which this server runs. 18.4.0 is out.",
    });

    expect(
      only(
        healthyFacts({
          version: NEWER,
          update: update({
            isSecurityUpdate: true,
            breakingChanges: [
              { version: "18.1.0", breakingChanges: ["SSO: Sign-in changes"] },
            ],
            breakingChangeCount: 1,
          }),
        }),
      ),
    ).toMatchObject({
      level: InstallationHealthLevel.Warn,
      sentence:
        "A published security advisory affects OneUptime 18.0.0, which this server runs. 18.4.0 is out, with 1 breaking change in between. Read them before you update.",
      details: ["18.1.0: SSO: Sign-in changes"],
    });
  });

  test(`a newer release out for more than ${UPDATE_BEHIND_DAYS} days is a warning, with when it came out`, () => {
    const behind: InstallationHealthFinding = only(
      healthyFacts({
        version: NEWER,
        update: update({ daysBehind: UPDATE_BEHIND_DAYS + 1 }),
      }),
    );

    expect(behind.level).toBe(InstallationHealthLevel.Warn);
    expect(behind.times).toEqual({ time: "2026-11-01T09:00:00.000Z" });
    expect(behind.sentence).toBe(
      "This server runs OneUptime 18.0.0, more than 30 days behind: a newer release came out on 2026-11-01 09:00 UTC. 18.4.0 is the latest.",
    );

    // On the day itself, still info.
    expect(
      only(
        healthyFacts({
          version: NEWER,
          update: update({ daysBehind: UPDATE_BEHIND_DAYS }),
        }),
      ).level,
    ).toBe(InstallationHealthLevel.Info);
  });

  test("a warning, as before, when what lies in between is not known", () => {
    for (const unknown of [
      undefined,
      null,
      update({ areBreakingChangesKnown: false }),
    ]) {
      const finding: InstallationHealthFinding = only(
        healthyFacts({ version: NEWER, update: unknown }),
      );

      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.sentence).toBe(
        "This server runs OneUptime 18.0.0. 18.4.0 is out.",
      );
    }
  });

  test("its lines reach a browser as the server sent them, and nothing that is not one", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        version: NEWER,
        update: update({
          breakingChanges: [
            { version: "18.4.0", breakingChanges: ["Helm: <b>bold</b>"] },
          ],
          breakingChangeCount: 1,
        }),
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });
    const sent: JSONObject = JSON.parse(JSON.stringify(answer)) as JSONObject;

    expect(InstallationHealthUtil.parseAnswer(sent)!.findings).toEqual(
      answer.findings,
    );

    const finding: JSONObject = (sent["findings"] as Array<JSONObject>)[0]!;

    expect(
      InstallationHealthUtil.parseAnswer({
        ...sent,
        findings: [
          { ...finding, details: ["One", 7, "", "x".repeat(5000)] },
          { ...finding, id: "other", details: "One" },
        ],
      })!.findings.map((parsed: InstallationHealthFinding) => {
        return parsed.details;
      }),
    ).toEqual([["One", "x".repeat(600)], undefined]);
  });

  test("worst first: info after every warning", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          version: NEWER,
          update: update(),
          migrations: { pending: 1, failure: null },
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.level;
      }),
    ).toEqual([InstallationHealthLevel.Warn, InstallationHealthLevel.Info]);
  });
});

describe("a newer release, as the update status says it (#12885)", () => {
  const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

  const status: (overrides?: Partial<UpdateStatus>) => UpdateStatus = (
    overrides?: Partial<UpdateStatus>,
  ): UpdateStatus => {
    return {
      state: UpdateState.UpdateAvailable,
      currentVersion: "18.0.0",
      isVersionComparable: true,
      isUpdateCheckDisabled: false,
      latestVersion: "18.4.0",
      latestVersionPublishedAt: "2026-12-03T00:00:00.000Z",
      isUpdateAvailable: true,
      isMajorUpgrade: false,
      breakingChanges: [],
      breakingChangeCount: 0,
      areBreakingChangesKnown: true,
      newerReleaseSince: "2026-11-01T00:00:00.000Z",
      recommendedVersion: null,
      advisories: [],
      latestVersionCheckedAt: "2026-12-04T08:00:00.000Z",
      advisoriesCheckedAt: "2026-12-04T08:00:00.000Z",
      lastCheckAttemptedAt: "2026-12-04T08:00:00.000Z",
      lastCheckFailure: null,
      ...(overrides || {}),
    };
  };

  test("is nothing without an update to take: the check is off, or this is OneUptime Cloud", () => {
    expect(UpdateAvailableHealthUtil.fromUpdateStatus(null, NOW)).toBeNull();
    expect(
      UpdateAvailableHealthUtil.fromUpdateStatus(
        status({ isUpdateAvailable: false, state: UpdateState.Unknown }),
        NOW,
      ),
    ).toBeNull();
  });

  test("counts the days since the first release above this one came out", () => {
    expect(UpdateAvailableHealthUtil.fromUpdateStatus(status(), NOW)).toEqual({
      breakingChanges: [],
      breakingChangeCount: 0,
      areBreakingChangesKnown: true,
      isSecurityUpdate: false,
      newerSince: "2026-11-01T00:00:00.000Z",
      daysBehind: 33,
    });
  });

  test("falls back to when the latest came out, and to no date at all", () => {
    expect(
      UpdateAvailableHealthUtil.fromUpdateStatus(
        status({ newerReleaseSince: null }),
        NOW,
      ),
    ).toMatchObject({ newerSince: "2026-12-03T00:00:00.000Z", daysBehind: 1 });
    expect(
      UpdateAvailableHealthUtil.fromUpdateStatus(
        status({ newerReleaseSince: null, latestVersionPublishedAt: null }),
        NOW,
      ),
    ).toMatchObject({ newerSince: null, daysBehind: null });
  });

  test("a security update or advisory says so", () => {
    for (const state of [
      UpdateState.SecurityUpdate,
      UpdateState.SecurityAdvisory,
    ]) {
      expect(
        UpdateAvailableHealthUtil.fromUpdateStatus(status({ state }), NOW)
          ?.isSecurityUpdate,
      ).toBe(true);
    }
  });

  test("why: an advisory first, then breaking changes, then how far behind", () => {
    const reasonOf: (
      overrides: Partial<InstallationHealthUpdate>,
    ) => UpdateAvailableReason = (
      overrides: Partial<InstallationHealthUpdate>,
    ): UpdateAvailableReason => {
      return UpdateAvailableHealthUtil.getReason({
        breakingChanges: [],
        breakingChangeCount: 0,
        areBreakingChangesKnown: true,
        isSecurityUpdate: false,
        newerSince: null,
        daysBehind: 2,
        ...overrides,
      });
    };

    expect(UpdateAvailableHealthUtil.getReason(null)).toBe(
      UpdateAvailableReason.Unknown,
    );
    expect(reasonOf({})).toBe(UpdateAvailableReason.Routine);
    expect(reasonOf({ daysBehind: null })).toBe(UpdateAvailableReason.Routine);
    expect(reasonOf({ areBreakingChangesKnown: false })).toBe(
      UpdateAvailableReason.Unknown,
    );
    expect(reasonOf({ daysBehind: 31 })).toBe(UpdateAvailableReason.Behind);
    expect(reasonOf({ daysBehind: 31, breakingChangeCount: 1 })).toBe(
      UpdateAvailableReason.BreakingChanges,
    );
    expect(
      reasonOf({
        daysBehind: 31,
        breakingChangeCount: 1,
        isSecurityUpdate: true,
      }),
    ).toBe(UpdateAvailableReason.SecurityAdvisory);
  });
});

describe("the server setup checklist, in its own words", () => {
  test("a fresh server: email, HTTPS and sign-ups to fix; SMS and calls, probes, backups worth a look; optional ones not at all", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          serverSetup: checklist({
            isHttpsSetUp: false,
            areSignupsClosed: false,
            email: channel(
              ServerSendingChannel.Email,
              ServerSendingState.NotSetUp,
            ),
            sms: channel(ServerSendingChannel.SMS, ServerSendingState.NotSetUp),
            call: channel(
              ServerSendingChannel.Call,
              ServerSendingState.NotSetUp,
            ),
            globalProbes: { total: 1, reporting: 0 },
            lastBackup: null,
            isBrowserPushSetUp: false,
            hasAiProvider: false,
            hasSingleSignOn: false,
          }),
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): [string, string] => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      ["setup-email", InstallationHealthLevel.Fix],
      ["setup-https", InstallationHealthLevel.Fix],
      ["setup-signups", InstallationHealthLevel.Fix],
      ["setup-sms-and-calls", InstallationHealthLevel.Warn],
      ["setup-probes", InstallationHealthLevel.Warn],
      ["setup-backups", InstallationHealthLevel.Warn],
    ]);

    const email: InstallationHealthFinding = findings[0]!;

    expect(email.title).toBe("Email");
    expect(email.words).toBe(
      SERVER_SETUP_STATUS_WORDS[ServerSetupCheckId.Email]["not-set-up"],
    );
    expect(email.fix).toBe(INSTALLATION_HEALTH_SETUP_FIX);
    expect(email.adminPath).toBe("/admin/settings/smtp");
    // The Self-Hosting Guide's HTTPS step, for either install (#7073).
    expect(findings[1]!.guidePath).toBe(
      "/docs/installation/self-hosting-guide#turn-on-https",
    );
  });

  test("a failing channel says since when, and what its provider said (#12942)", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          email: channel(
            ServerSendingChannel.Email,
            ServerSendingState.Failing,
          ),
        }),
      }),
    );

    expect(finding.id).toBe("setup-email");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "Failing: emails have not gone out since 2026-11-10 09:30 UTC. smtp.example.com said: 535 Authentication failed",
    );
  });

  // #12897: a run backup.sh refused for want of room says so, as Server Setup does.
  test("a backup refused for lack of disk space says so, and since when", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          lastBackup: null,
          lastScriptBackup: {
            at: EARLIER,
            succeeded: false,
            sizeInBytes: null,
            refused: BackupScriptRefusal.NoRoom,
          },
        }),
      }),
    );

    expect(finding.id).toBe("setup-backups");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "Failing: the last backup failed on 2026-11-10 09:30 UTC for lack of disk space.",
    );
  });

  // #12899: a backup whose copy off the server failed says that, not that the backup failed.
  test("a backup that was not copied off the server says so, and since when; one that was says nothing", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          lastBackup: null,
          lastScriptBackup: {
            at: EARLIER,
            succeeded: true,
            sizeInBytes: 2048,
            offsite: BackupScriptOffsiteOutcome.Failed,
          },
        }),
      }),
    );

    expect(finding.id).toBe("setup-backups");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "Failing: the last backup, on 2026-11-10 09:30 UTC, was not copied off the server.",
    );

    // A run that just finished, so that it is not out of date either.
    const justNow: string = new Date().toISOString();

    for (const offsite of [
      BackupScriptOffsiteOutcome.Ok,
      BackupScriptOffsiteOutcome.Skipped,
      // #13028: Server Setup says the ClickHouse part stays where ClickHouse wrote it; nothing to fix.
      BackupScriptOffsiteOutcome.ClickhouseNotCopied,
    ]) {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            serverSetup: checklist({
              lastBackup: null,
              lastScriptBackup: {
                at: justNow,
                succeeded: true,
                sizeInBytes: 2048,
                offsite: offsite,
              },
            }),
          }),
        ).filter((entry: InstallationHealthFinding) => {
          return entry.id === "setup-backups";
        }),
      ).toEqual([]);
    }
  });

  // #12788: backups set up that failed or stopped are something to fix; never set up, a warning.
  test("backups that failed or stopped are something to fix", () => {
    const dayMs: number = 24 * 60 * 60 * 1000;
    const levelOf: (overrides: Partial<ServerSetupFacts>) => string = (
      overrides: Partial<ServerSetupFacts>,
    ): string => {
      return only(healthyFacts({ serverSetup: checklist(overrides) })).level;
    };

    expect(
      levelOf({
        lastBackup: null,
        lastScriptBackup: {
          at: new Date(Date.now() - dayMs).toISOString(),
          succeeded: false,
          sizeInBytes: null,
        },
      }),
    ).toBe(InstallationHealthLevel.Fix);
    expect(
      levelOf({
        lastBackup: null,
        lastScriptBackup: {
          at: new Date(Date.now() - 8 * dayMs).toISOString(),
          succeeded: true,
          sizeInBytes: 2048,
        },
      }),
    ).toBe(InstallationHealthLevel.Fix);
    expect(
      levelOf({
        hasScheduledBackups: true,
        lastBackup: {
          succeeded: false,
          finishedAt: EARLIER,
          error: "disk full",
        },
      }),
    ).toBe(InstallationHealthLevel.Fix);
    expect(levelOf({ lastBackup: null })).toBe(InstallationHealthLevel.Warn);
  });

  test("a failing channel that says no why, or not whom it was sent through, says since when alone", () => {
    for (const facts of [
      { lastFailure: null, sentThrough: "smtp.example.com" },
      { lastFailure: "535 Authentication failed", sentThrough: null },
    ]) {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          serverSetup: checklist({
            email: {
              ...channel(
                ServerSendingChannel.Email,
                ServerSendingState.Failing,
              ),
              lastFailure: facts.lastFailure,
            },
            emailSentThrough: facts.sentThrough,
          }),
        }),
      );

      expect(finding.sentence).toBe(
        "Failing: emails have not gone out since 2026-11-10 09:30 UTC.",
      );
    }
  });

  test("a step an admin chose to do without is finished: nothing to say", () => {
    expect(
      InstallationHealthUtil.evaluate(
        healthyFacts({
          serverSetup: checklist({
            sms: channel(ServerSendingChannel.SMS, ServerSendingState.NotSetUp),
            call: channel(
              ServerSendingChannel.Call,
              ServerSendingState.NotSetUp,
            ),
            choices: {
              choices: {
                [ServerSetupCheckId.SmsAndCalls]: {
                  kind: ServerSetupChoiceKind.Skipped,
                  at: EARLIER,
                  byUserId: null,
                },
              },
              hiddenBy: {},
            },
          }),
        }),
      ),
    ).toEqual([]);
  });
});

/*
 * #12942: a failing channel says why - what its provider said - in Admin
 * Health, `npm run doctor` and the support bundle, as the Setup page says
 * it; and SMS, calls or push that was set up and now fails is something to
 * fix, so `npm run doctor` exits 1 for it.
 */
describe("a failing channel says why, and one that pages people is to fix", () => {
  const TWILIO_SAID: string = "Authenticate";

  function failing(
    name: ServerSendingChannel,
    lastFailure: string,
    more: Partial<ServerChannelStatus> = {},
  ): ServerChannelStatus {
    return {
      ...channel(name, ServerSendingState.Failing),
      lastFailure: lastFailure,
      ...more,
    };
  }

  test("SMS that Twilio refuses: to fix, with what Twilio said", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          sms: failing(ServerSendingChannel.SMS, TWILIO_SAID),
        }),
      }),
    );

    expect(finding.id).toBe("setup-sms-and-calls");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_SETUP_REASON_WORDS.smsAndCalls,
    );
    expect(finding.sentence).toBe(
      "Failing: SMS or calls have not gone out since 2026-11-10 09:30 UTC. Twilio said: Authenticate",
    );
    expect(finding.values).toEqual({
      time: "2026-11-10 09:30 UTC",
      reason: TWILIO_SAID,
      sentThrough: "Twilio",
    });
  });

  test("SMS the carriers did not deliver: says they were not delivered, and why", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          sms: failing(
            ServerSendingChannel.SMS,
            "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
            { isUndelivered: true },
          ),
        }),
      }),
    );

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_SETUP_REASON_WORDS.smsAndCallsUndelivered,
    );
    expect(finding.sentence).toBe(
      "Failing: SMS or calls sent since 2026-11-10 09:30 UTC were not delivered. Twilio said: Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
    );
  });

  test("SMS whose Twilio account was refused when the credentials were checked: to fix, and says when they were checked (#12949)", () => {
    const CHECKED: string = "2026-11-11T07:00:00.000Z";
    const REFUSED: string =
      "Twilio error 20003: Twilio did not accept the account's credentials.";
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          sms: failing(ServerSendingChannel.SMS, REFUSED, {
            credentialsCheckedAt: CHECKED,
            isCredentialsRefused: true,
          }),
        }),
      }),
    );

    expect(finding.id).toBe("setup-sms-and-calls");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_SETUP_REASON_WORDS.credentialsRefused,
    );
    expect(finding.sentence).toBe(
      `Failing: Twilio refused this server's credentials when they were checked on 2026-11-11 07:00 UTC. Twilio said: ${REFUSED}`,
    );
  });

  test("push that fails: to fix, with what was answered", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          push: failing(
            ServerSendingChannel.Push,
            "Request failed to https://oneuptime.com/api/notification/push-relay/send. Connection refused",
          ),
        }),
      }),
    );

    expect(finding.id).toBe("setup-browser-push");
    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.sentence).toBe(
      "Failing: push notifications have not gone out since 2026-11-10 09:30 UTC. The push service said: Request failed to https://oneuptime.com/api/notification/push-relay/send. Connection refused",
    );
  });

  test("SMS not set up, or set up and not tried yet: worth a look, as before", () => {
    for (const state of [
      ServerSendingState.NotSetUp,
      ServerSendingState.Untested,
    ]) {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          serverSetup: checklist({
            sms: channel(ServerSendingChannel.SMS, state),
            call: channel(
              ServerSendingChannel.Call,
              ServerSendingState.NotSetUp,
            ),
          }),
        }),
      );

      expect({ state, level: finding.level }).toEqual({
        state,
        level: InstallationHealthLevel.Warn,
      });
      expect(finding.values["reason"]).toBeUndefined();
    }
  });

  test("a reason as long as a page is cut to what a line shows, on one line", () => {
    const finding: InstallationHealthFinding = only(
      healthyFacts({
        serverSetup: checklist({
          sms: failing(
            ServerSendingChannel.SMS,
            `Refused:\n${"x".repeat(1000)}`,
          ),
        }),
      }),
    );

    expect(finding.values["reason"]!.length).toBe(
      MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH,
    );
    expect(finding.values["reason"]!.startsWith("Refused: x")).toBe(true);
    expect(finding.values["reason"]!.endsWith("…")).toBe(true);
  });

  test("npm run doctor prints the SMS finding with Twilio's words, as something to fix", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        serverSetup: checklist({
          sms: failing(ServerSendingChannel.SMS, TWILIO_SAID),
        }),
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    const printed: Array<{
      level: string;
      message: string;
      fix: string | null;
    }> = doctor.serverFindings(
      { status: 200, json: JSON.parse(JSON.stringify(answer)) },
      "https://oneuptime.example.com",
    );

    // Worst first, and the only one to fix: the doctor exits 1 for it.
    expect(printed[0]).toEqual(
      expect.objectContaining({
        level: "fix",
        message:
          "SMS and calls: Failing: SMS or calls have not gone out since 2026-11-10 09:30 UTC. Twilio said: Authenticate",
      }),
    );
    expect(
      printed.filter((line: { level: string }): boolean => {
        return line.level === "fix";
      }),
    ).toHaveLength(1);
  });

  test("what each provider said is scrubbed where the facts are read, the checks' and their channels'", () => {
    const answer: ServerSetupChecklistAnswer = checklist({
      sms: failing(ServerSendingChannel.SMS, "Refused: Bearer abc.def.ghi"),
    });

    const scrubbed: ServerSetupChecklistAnswer =
      InstallationHealthSetupReason.withScrubbedReasons(
        answer,
        (text: string): string => {
          return text.replace(/Bearer \S+/g, "Bearer ***REDACTED***");
        },
      );

    expect(JSON.stringify(scrubbed)).not.toContain("abc.def.ghi");
    expect(
      ServerSetupChecklistUtil.getCheck(
        scrubbed,
        ServerSetupCheckId.SmsAndCalls,
      )!.reason,
    ).toBe("Refused: Bearer ***REDACTED***");
    // Nothing else changes.
    expect(
      ServerSetupChecklistUtil.getCheck(
        scrubbed,
        ServerSetupCheckId.SmsAndCalls,
      )!.status,
    ).toBe(ServerSetupStatus.Failing);
  });
});

describe("worst first", () => {
  test("every fix before every warn, each level in its own order", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          isValkeyConnected: false,
          queues: [],
          migrations: { pending: 1, failure: null },
          version: {
            current: "1.0.0",
            latest: "2.0.0",
            isUpdateAvailable: true,
            isUpdateCheckDisabled: false,
          },
          serverSetup: checklist({
            email: channel(
              ServerSendingChannel.Email,
              ServerSendingState.NotSetUp,
            ),
          }),
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.Valkey,
      "setup-email",
      InstallationHealthFindingId.MigrationsPending,
      InstallationHealthFindingId.UpdateAvailable,
    ]);
  });
});

/*
 * The values a fix says and its words do not, each filled wherever the
 * finding is: the commands that free the telemetry past its retention
 * (#12779), whose tables and partitions the words name.
 */
const FIX_ONLY_VALUES: Partial<
  Record<InstallationHealthFindingId, Array<string>>
> = {
  [InstallationHealthFindingId.RetentionNotApplied]: ["materialize", "drop"],
};

describe("the words", () => {
  test("every finding's words, fix and title are filled from its own values, with no placeholder left", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[id];
      const placeholders: Array<string> = getTemplatePlaceholders(words.words);

      // The fix uses no value the words do not, but the commands only it gives.
      for (const placeholder of getTemplatePlaceholders(words.fix)) {
        expect([...placeholders, ...(FIX_ONLY_VALUES[id] || [])]).toContain(
          placeholder,
        );
      }

      expect(words.title.length).toBeGreaterThan(0);
      expect(words.words.endsWith(".") || words.words.endsWith("}}")).toBe(
        true,
      );
      expect(words.fix.endsWith(".")).toBe(true);
    }
  });

  test("a finding is filled for a terminal", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.finding({
      id: "x",
      level: InstallationHealthLevel.Warn,
      title: "T",
      words: "{{a}} and {{b}}.",
      fix: "Fix {{a}}.",
      values: { a: "one", b: "two" },
    });

    expect(finding.sentence).toBe("one and two.");
    expect(finding.fixSentence).toBe("Fix one.");
    expect(finding.adminPath).toBe(null);
  });

  test("a time it cannot read is said as unknown", () => {
    expect(InstallationHealthUtil.formatTime(null)).toBe("an unknown date");
    expect(InstallationHealthUtil.formatTime("not a date")).toBe(
      "an unknown date",
    );
  });
});

describe("the answer, read back in a browser", () => {
  test("round-trips", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: healthyFacts({
        isClickhouseConnected: false,
        serverSetup: checklist({
          email: channel(
            ServerSendingChannel.Email,
            ServerSendingState.NotSetUp,
          ),
        }),
      }),
      addressProof: null,
      checkedAt: EARLIER,
    });

    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("what is not an answer is null", () => {
    expect(InstallationHealthUtil.parseAnswer(null)).toBe(null);
    expect(InstallationHealthUtil.parseAnswer("<html>")).toBe(null);
    expect(InstallationHealthUtil.parseAnswer({ findings: "x" })).toBe(null);
  });

  test("a row that is not a finding is left out, and the rest put worst first", () => {
    const parsed: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [
          { id: "e", level: "info", title: "E", words: "E is out." },
          { id: "a", level: "warn", title: "A", words: "A is slow." },
          { id: "b", level: "panic", title: "B", words: "B." },
          { id: "c", level: "fix", title: "C" },
          "nonsense",
          { id: "d", level: "fix", title: "D", words: "D is down." },
        ],
        checked: ["postgres", "nonsense"],
      });

    // A note (#12885) comes after everything worth a look.
    expect(ids(parsed!.findings)).toEqual(["d", "a", "e"]);
    expect(parsed!.checked).toEqual([InstallationHealthCheck.Postgres]);
    expect(parsed!.version).toEqual({
      current: "",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    });
  });

  test("a link is a path on this server, never another host's address", () => {
    const parsed: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [
          {
            id: "a",
            level: "fix",
            title: "A",
            words: "A.",
            adminPath: "https://evil.example.com/admin",
            guidePath: "//evil.example.com/docs",
          },
          {
            id: "b",
            level: "fix",
            title: "B",
            words: "B.",
            adminPath: "/admin/setup",
          },
        ],
      });

    expect(parsed!.findings[0]!.adminPath).toBe(null);
    expect(parsed!.findings[0]!.guidePath).toBe(null);
    expect(parsed!.findings[1]!.adminPath).toBe("/admin/setup");
  });
});

/*
 * #12759: a check that could not run is named, with why, and left out of
 * what was looked at - never read as all right.
 */
describe("the checks that could not run", () => {
  function answerOf(facts: InstallationHealthFacts): InstallationHealthAnswer {
    return InstallationHealthUtil.getAnswer({
      facts: facts,
      addressProof: null,
      checkedAt: EARLIER,
    });
  }

  function checksOf(
    unchecked: Array<InstallationHealthUnchecked> | undefined,
  ): Array<InstallationHealthCheck> {
    return (unchecked || []).map(
      (entry: InstallationHealthUnchecked): InstallationHealthCheck => {
        return entry.check;
      },
    );
  }

  test("a read that failed is worth a look: the check, the first line of why, and where it is looked into; it is not counted as looked at", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      clickhouseDisks: [],
      unchecked: [
        {
          check: InstallationHealthCheck.ClickhouseDisk,
          reason: InstallationHealthUncheckedReason.Failed,
          error: "Timeout error.",
        },
      ],
    });
    const finding: InstallationHealthFinding = only(facts);

    expect(finding.id).toBe("unchecked-clickhouse-disk");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("ClickHouse disk");
    expect(finding.sentence).toBe("Could not be checked: Timeout error.");
    expect(finding.fixSentence).toBe(INSTALLATION_HEALTH_UNCHECKED_FIX.failed);
    expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);

    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(answer.checked).toEqual(
      Object.values(InstallationHealthCheck).filter(
        (check: InstallationHealthCheck): boolean => {
          return check !== InstallationHealthCheck.ClickhouseDisk;
        },
      ),
    );
    expect(answer.unchecked).toEqual([
      {
        check: InstallationHealthCheck.ClickhouseDisk,
        title: "ClickHouse disk",
        words:
          INSTALLATION_HEALTH_UNCHECKED_WORDS[
            InstallationHealthUncheckedReason.Failed
          ],
        values: { error: "Timeout error." },
        sentence: "Could not be checked: Timeout error.",
      },
    ]);
  });

  test("ClickHouse replicas that did not answer are named, worth a look, and the disks that answered are still read", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        healthyFacts({
          clickhouseDisks: [
            {
              name: "clickhouse-1 default",
              freeInBytes: 5 * GB,
              totalInBytes: 100 * GB,
            },
          ],
          unchecked: [
            {
              check: InstallationHealthCheck.ClickhouseDisk,
              reason: InstallationHealthUncheckedReason.ReplicasUnanswered,
              replicas: ["clickhouse-2", "clickhouse-3"],
            },
          ],
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.ClickhouseDisk,
      "unchecked-clickhouse-disk",
    ]);
    expect(findings[1]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[1]!.sentence).toBe(
      "Could not be checked on clickhouse-2, clickhouse-3, which did not answer.",
    );
    expect(findings[1]!.fixSentence).toBe(
      INSTALLATION_HEALTH_UNCHECKED_FIX.replicasUnanswered,
    );
  });

  test("one not asked because a datastore it needs does not answer is no finding of its own - the datastore's is - but is named", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      isClickhouseConnected: false,
      clickhouseDisks: [],
      unchecked: [
        {
          check: InstallationHealthCheck.ClickhouseDisk,
          reason: InstallationHealthUncheckedReason.DatastoreDown,
          datastore: InstallationHealthCheck.Clickhouse,
        },
      ],
    });

    expect(ids(InstallationHealthUtil.evaluate(facts))).toEqual([
      InstallationHealthFindingId.Clickhouse,
    ]);

    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(answer.checked).not.toContain(
      InstallationHealthCheck.ClickhouseDisk,
    );
    expect(answer.unchecked).toEqual([
      {
        check: InstallationHealthCheck.ClickhouseDisk,
        title: "ClickHouse disk",
        words:
          INSTALLATION_HEALTH_UNCHECKED_WORDS[
            InstallationHealthUncheckedReason.DatastoreDown
          ],
        values: { datastore: "ClickHouse" },
        sentence: "Could not be checked, as ClickHouse does not answer.",
      },
    ]);
  });

  test("who works the queues, where Valkey did not list its connections, is named as not known, with no finding", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      queues: [{ name: "Worker", waiting: 3, workers: null, overdue: null }],
    });

    expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);

    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(answer.checked).not.toContain(InstallationHealthCheck.QueueWorkers);
    expect(answer.unchecked).toEqual([
      {
        check: InstallationHealthCheck.QueueWorkers,
        title: "Queue workers",
        words:
          INSTALLATION_HEALTH_UNCHECKED_WORDS[
            InstallationHealthUncheckedReason.ConnectionsUnlisted
          ],
        values: {},
        sentence:
          INSTALLATION_HEALTH_UNCHECKED_WORDS[
            InstallationHealthUncheckedReason.ConnectionsUnlisted
          ],
      },
    ]);
  });

  test("queues that could not be read leave who works them unknown too, for the same reason, and are one finding", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      queues: [],
      unchecked: [
        {
          check: InstallationHealthCheck.Queues,
          reason: InstallationHealthUncheckedReason.Failed,
          error: "Connection is closed. (Worker)",
        },
      ],
    });

    expect(ids(InstallationHealthUtil.evaluate(facts))).toEqual([
      "unchecked-queues",
    ]);

    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(checksOf(answer.unchecked)).toEqual([
      InstallationHealthCheck.Queues,
      InstallationHealthCheck.QueueWorkers,
    ]);
    expect(
      answer.unchecked!.map((entry: InstallationHealthUnchecked): string => {
        return entry.sentence;
      }),
    ).toEqual([
      "Could not be checked: Connection is closed. (Worker)",
      "Could not be checked: Connection is closed. (Worker)",
    ]);
    expect(answer.checked).not.toContain(InstallationHealthCheck.Queues);
    expect(answer.checked).not.toContain(InstallationHealthCheck.QueueWorkers);
  });

  test("a check said twice is named once, as it was first said", () => {
    const answer: InstallationHealthAnswer = answerOf(
      healthyFacts({
        unchecked: [
          {
            check: InstallationHealthCheck.ClickhouseHealth,
            reason: InstallationHealthUncheckedReason.DatastoreDown,
            datastore: InstallationHealthCheck.Clickhouse,
          },
          {
            check: InstallationHealthCheck.ClickhouseHealth,
            reason: InstallationHealthUncheckedReason.Failed,
            error: "Timeout error.",
          },
        ],
      }),
    );

    expect(answer.unchecked).toHaveLength(1);
    expect(answer.unchecked![0]!.sentence).toBe(
      "Could not be checked, as ClickHouse does not answer.",
    );
    expect(answer.findings).toEqual([]);
  });

  test("a reason without its detail still reads as a sentence", () => {
    expect(
      InstallationHealthUtil.uncheckedOf({
        check: InstallationHealthCheck.Migrations,
        reason: InstallationHealthUncheckedReason.Failed,
      }).sentence,
    ).toBe("Could not be checked: no reason was given");
    expect(
      InstallationHealthUtil.uncheckedOf({
        check: InstallationHealthCheck.OwnChecks,
        reason: InstallationHealthUncheckedReason.DatastoreDown,
      }).sentence,
    ).toBe("Could not be checked, as a datastore does not answer.");
    expect(
      InstallationHealthUtil.uncheckedOf({
        check: InstallationHealthCheck.ClickhouseDisk,
        reason: InstallationHealthUncheckedReason.ReplicasUnanswered,
      }).sentence,
    ).toBe("Could not be checked on a replica, which did not answer.");
  });

  test("every check has a name, and every reason its words, filled only from the values it gives", () => {
    for (const check of Object.values(InstallationHealthCheck)) {
      expect(INSTALLATION_HEALTH_CHECK_TITLES[check].length).toBeGreaterThan(0);
    }

    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UNCHECKED_WORDS[
          InstallationHealthUncheckedReason.Failed
        ],
      ),
    ).toEqual(["error"]);
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UNCHECKED_WORDS[
          InstallationHealthUncheckedReason.DatastoreDown
        ],
      ),
    ).toEqual(["datastore"]);
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UNCHECKED_WORDS[
          InstallationHealthUncheckedReason.ConnectionsUnlisted
        ],
      ),
    ).toEqual([]);
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UNCHECKED_WORDS[
          InstallationHealthUncheckedReason.ReplicasUnanswered
        ],
      ),
    ).toEqual(["replicas"]);
    expect(
      getTemplatePlaceholders(INSTALLATION_HEALTH_UNCHECKED_FIX.failed),
    ).toEqual([]);
    expect(
      getTemplatePlaceholders(
        INSTALLATION_HEALTH_UNCHECKED_FIX.replicasUnanswered,
      ),
    ).toEqual([]);
  });

  test("read back in a browser: round-trips, a row it does not know is left out, and an older server's answer has none", () => {
    const answer: InstallationHealthAnswer = answerOf(
      healthyFacts({
        isClickhouseConnected: false,
        clickhouseDisks: [],
        unchecked: [
          {
            check: InstallationHealthCheck.PostgresHealth,
            reason: InstallationHealthUncheckedReason.Failed,
            error: "permission denied for table pg_stat_activity",
          },
          {
            check: InstallationHealthCheck.ClickhouseDisk,
            reason: InstallationHealthUncheckedReason.DatastoreDown,
            datastore: InstallationHealthCheck.Clickhouse,
          },
        ],
      }),
    );

    expect(ids(answer.findings)).toEqual([
      InstallationHealthFindingId.Clickhouse,
      "unchecked-postgres-health",
    ]);
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);

    const parsed: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [],
        checked: [],
        unchecked: [
          "nonsense",
          { check: "a-check-of-later", title: "Later", words: "Later." },
          { check: "postgres-health", title: "PostgreSQL health" },
          {
            check: "clickhouse-disk",
            title: "ClickHouse disk",
            words: "Could not be checked: {{error}}",
            values: { error: "Timeout error.", count: 3, nested: { a: 1 } },
          },
        ],
      });

    expect(parsed!.unchecked).toEqual([
      {
        check: InstallationHealthCheck.ClickhouseDisk,
        title: "ClickHouse disk",
        words: "Could not be checked: {{error}}",
        values: { error: "Timeout error.", count: "3" },
        sentence: "Could not be checked: Timeout error.",
      },
    ]);
    expect(
      InstallationHealthUtil.parseAnswer({ findings: [], checked: [] }),
    ).not.toHaveProperty("unchecked");
  });

  /*
   * #12760: a read that does not answer within its deadline answers its
   * fallback, and its check could not run: worth a look, with the seconds
   * it had, in the reader's plural.
   */
  test("a read that ran out of time is worth a look, with the seconds it had, and is not counted as looked at", () => {
    const facts: InstallationHealthFacts = healthyFacts({
      clickhouseDisks: [],
      unchecked: [
        {
          check: InstallationHealthCheck.ClickhouseDisk,
          reason: InstallationHealthUncheckedReason.TimedOut,
          seconds: 6,
        },
      ],
    });
    const finding: InstallationHealthFinding = only(facts);

    expect(finding.id).toBe("unchecked-clickhouse-disk");
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.title).toBe("ClickHouse disk");
    expect(finding.sentence).toBe(
      "Could not be checked: no answer within 6 seconds.",
    );
    expect(finding.fixSentence).toBe(
      INSTALLATION_HEALTH_UNCHECKED_FIX.timedOut,
    );
    expect(finding.plurals).toEqual({
      seconds: { count: 6, ...INSTALLATION_HEALTH_SECONDS },
    });

    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(answer.checked).not.toContain(
      InstallationHealthCheck.ClickhouseDisk,
    );
    expect(answer.unchecked).toEqual([
      {
        check: InstallationHealthCheck.ClickhouseDisk,
        title: "ClickHouse disk",
        words:
          INSTALLATION_HEALTH_UNCHECKED_WORDS[
            InstallationHealthUncheckedReason.TimedOut
          ],
        values: { seconds: "6 seconds" },
        plurals: {
          seconds: { count: 6, ...INSTALLATION_HEALTH_SECONDS },
        },
        sentence: "Could not be checked: no answer within 6 seconds.",
      },
    ]);
    // Read back in a browser with its count, and one second is one.
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)))!
        .unchecked,
    ).toEqual(answer.unchecked);
    expect(
      answerOf(
        healthyFacts({
          clickhouseDisks: [],
          unchecked: [
            {
              check: InstallationHealthCheck.ClickhouseDisk,
              reason: InstallationHealthUncheckedReason.TimedOut,
              seconds: 1,
            },
          ],
        }),
      ).unchecked![0]!.sentence,
    ).toBe("Could not be checked: no answer within 1 second.");
  });

  test("who works the queues could not be told while the queues ran out of time, said the same way, with no finding of its own", () => {
    const answer: InstallationHealthAnswer = answerOf(
      healthyFacts({
        queues: [],
        unchecked: [
          {
            check: InstallationHealthCheck.Queues,
            reason: InstallationHealthUncheckedReason.TimedOut,
            seconds: 6,
          },
        ],
      }),
    );

    expect(
      answer.findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual(["unchecked-queues"]);
    expect(checksOf(answer.unchecked)).toEqual([
      InstallationHealthCheck.Queues,
      InstallationHealthCheck.QueueWorkers,
    ]);
    expect(answer.unchecked![1]!.sentence).toBe(
      "Could not be checked: no answer within 6 seconds.",
    );
    expect(answer.unchecked![1]!.plurals).toEqual({
      seconds: { count: 6, ...INSTALLATION_HEALTH_SECONDS },
    });
  });
});

function makeProbeReplica(
  overrides: Partial<ProbeReplicaDiagnostics> = {},
): ProbeReplicaDiagnostics {
  return {
    instanceId: "probe-pod-1",
    hostname: "probe-pod-1",
    reportedVersion: "14.0.100",
    reportedAt: EARLIER,
    uptimeSeconds: 3600,
    monitoringWorkers: 4,
    monitorFetchLimit: 50,
    invertedBatching: false,
    monitorSlotsUsed: 1,
    monitorSlotsTotal: 50,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 2,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 10,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 0,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 50,
    rssBytes: 256 * 1024 * 1024,
    heapUsedBytes: 128 * 1024 * 1024,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: 512 * 1024 * 1024,
    ...overrides,
  };
}

describe("Day 2 Operations automatic root-cause detection (#12025)", () => {
  describe("Queue Valkey & Valkey health", () => {
    test("separate Queue Valkey disconnected is a Fix linking to Redis health", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          isQueueValkeySeparate: true,
          isQueueValkeyConnected: false,
        }),
      );

      expect(finding.id).toBe(InstallationHealthFindingId.QueueValkey);
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);
      expect(finding.sentence).toContain("Queue Valkey does not answer");
      expect(finding.sentence).toContain("background jobs in PostgreSQL");
      expect(finding.fixSentence).toContain("VALKEY_QUEUE_HOST");
    });

    test("Queue Valkey silent when queues share primary Valkey or Queue Valkey is connected", () => {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            isQueueValkeySeparate: false,
            isQueueValkeyConnected: false,
          }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            isQueueValkeySeparate: true,
            isQueueValkeyConnected: true,
          }),
        ),
      ).toEqual([]);
    });

    test("wrong eviction policy is a Fix on both primary Valkey and separate Queue Valkey", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: { maxMemoryPolicy: "allkeys-lru" },
            queueValkeyHealth: { maxMemoryPolicy: "volatile-lru" },
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.ValkeyEvictionPolicy,
        `${InstallationHealthFindingId.ValkeyEvictionPolicy}-queue`,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[0]!.sentence).toContain("allkeys-lru");
      expect(findings[0]!.fixSentence).toContain("noeviction");
      expect(findings[0]!.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.redis,
      );
      expect(findings[1]!.sentence).toContain("Queue Valkey");
      expect(findings[1]!.sentence).toContain("volatile-lru");
    });

    test("noeviction and unknown policy raise no eviction-policy finding", () => {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: { maxMemoryPolicy: "noeviction" },
            queueValkeyHealth: { maxMemoryPolicy: "unknown" },
          }),
        ),
      ).toEqual([]);
    });

    /*
     * OneUptime Health's one rule (HealthThresholds, #12768): worth a look
     * where Health > Capacity says near the limit (70%), something to fix
     * where ingest refuses telemetry (85%). It was 80% and 90%.
     */
    test("Valkey memory pressure warns at 70% and is a Fix at 85%, linking to Capacity", () => {
      expect(VALKEY_MEMORY_WARN_PERCENT).toBe(70);
      expect(VALKEY_MEMORY_FIX_PERCENT).toBe(85);

      const warn: InstallationHealthFinding = only(
        healthyFacts({
          valkeyHealth: {
            usedMemoryInBytes: VALKEY_MEMORY_WARN_PERCENT * 1024 * 1024,
            maxMemoryInBytes: 100 * 1024 * 1024,
          },
        }),
      );
      expect(warn.id).toBe(InstallationHealthFindingId.ValkeyMemory);
      expect(warn.level).toBe(InstallationHealthLevel.Warn);
      expect(warn.values["percent"]).toBe(String(VALKEY_MEMORY_WARN_PERCENT));
      expect(warn.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.capacity);

      const fix: InstallationHealthFinding = only(
        healthyFacts({
          queueValkeyHealth: {
            usedMemoryInBytes: VALKEY_MEMORY_FIX_PERCENT * 1024 * 1024,
            maxMemoryInBytes: 100 * 1024 * 1024,
          },
        }),
      );
      expect(fix.id).toBe(`${InstallationHealthFindingId.ValkeyMemory}-queue`);
      expect(fix.level).toBe(InstallationHealthLevel.Fix);
      expect(fix.sentence).toContain("Queue Valkey");

      // Under the warn line: silent.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: {
              usedMemoryInBytes: 69 * 1024 * 1024,
              maxMemoryInBytes: 100 * 1024 * 1024,
            },
          }),
        ),
      ).toEqual([]);
    });

    // Capacity calls it near its limit, so the card does too (#12768).
    test("a Valkey with no maxmemory is worth a look, linking to Capacity", () => {
      const noLimit: InstallationHealthFinding = only(
        healthyFacts({
          queueValkeyHealth: {
            usedMemoryInBytes: 500 * 1024 * 1024,
            maxMemoryInBytes: 0,
            maxMemoryPolicy: "noeviction",
          },
        }),
      );

      expect(noLimit.id).toBe(
        `${InstallationHealthFindingId.ValkeyMemory}-queue`,
      );
      expect(noLimit.level).toBe(InstallationHealthLevel.Warn);
      expect(noLimit.words).toBe(
        INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.words,
      );
      expect(noLimit.sentence).toBe(
        `Queue Valkey has no memory limit (maxmemory): it uses ${InstallationHealthUtil.formatBytes(500 * 1024 * 1024)}, and can grow until the server it runs on runs out of memory. Then it is killed, and what it holds is lost unless it keeps it on disk.`,
      );
      expect(noLimit.fix).toBe(INSTALLATION_HEALTH_VALKEY_NO_MEMORY_LIMIT.fix);
      expect(noLimit.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.capacity);

      // INFO memory not read: nothing to say of it.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: { usedMemoryInBytes: 0, maxMemoryInBytes: 0 },
          }),
        ),
      ).toEqual([]);
    });

    /*
     * What Valkey evicted and refused lately, not since it started
     * (ValkeyCounters, #12769): told over the window the readings it keeps
     * give, and gone half an hour after it stops, with no restart.
     */
    test("Valkey's evictions and refused connections are told over the last half hour", () => {
      const DAY: number = 24 * 60 * 60;
      const halfHour: (
        evictedKeys: number,
        rejectedConnections: number,
      ) => ValkeyCounterWindow = (
        evictedKeys: number,
        rejectedConnections: number,
      ): ValkeyCounterWindow => {
        return { seconds: 30 * 60, evictedKeys, rejectedConnections };
      };

      const evicted: InstallationHealthFinding = only(
        healthyFacts({
          valkeyHealth: {
            evictedKeys: 8410,
            uptimeInSeconds: 40 * DAY,
            runId: "run-1",
            counterWindow: halfHour(1240, 0),
          },
        }),
      );

      expect(evicted.id).toBe(InstallationHealthFindingId.ValkeyEvictions);
      expect(evicted.level).toBe(InstallationHealthLevel.Fix);
      expect(evicted.words).toBe(
        INSTALLATION_HEALTH_VALKEY_COUNTED_LATELY_WORDS.evicted,
      );
      expect(evicted.sentence).toBe(
        "Valkey evicted 1240 keys in the last 30 minutes, dropping rate-limit counters, distributed locks or cached data (8410 since it started).",
      );
      expect(evicted.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);

      // None in the window: nothing, however many since it started.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: {
              evictedKeys: 8410,
              rejectedConnections: 900,
              uptimeInSeconds: 40 * DAY,
              counterWindow: halfHour(0, 0),
            },
          }),
        ),
      ).toEqual([]);

      // No earlier reading: on a Valkey up for days, they cannot be placed.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: {
              evictedKeys: 8410,
              uptimeInSeconds: 40 * DAY,
              counterWindow: null,
            },
          }),
        ),
      ).toEqual([]);

      // On one up for less than an hour, they are recent.
      expect(
        only(
          healthyFacts({
            valkeyHealth: {
              evictedKeys: 42,
              uptimeInSeconds: 50 * 60,
              counterWindow: null,
            },
          }),
        ).sentence,
      ).toBe(
        "Valkey evicted 42 keys in the last 50 minutes, dropping rate-limit counters, distributed locks or cached data (42 since it started).",
      );

      // Refused connections: the same rule, something to fix from 100.
      const refused: (inWindow: number) => InstallationHealthFinding = (
        inWindow: number,
      ): InstallationHealthFinding => {
        return only(
          healthyFacts({
            queueValkeyHealth: {
              rejectedConnections: 5000,
              uptimeInSeconds: 40 * DAY,
              counterWindow: halfHour(0, inWindow),
            },
          }),
        );
      };

      expect(refused(3).id).toBe(
        `${InstallationHealthFindingId.ValkeyRejectedConnections}-queue`,
      );
      expect(refused(3).level).toBe(InstallationHealthLevel.Warn);
      expect(refused(3).sentence).toBe(
        "Queue Valkey rejected 3 client connections in the last 30 minutes because it reached its client limit (5000 since it started).",
      );
      expect(refused(VALKEY_REJECTED_CONNECTIONS_FIX_COUNT).level).toBe(
        InstallationHealthLevel.Fix,
      );
    });

    /*
     * The acceptance of #12769, through the readings themselves: keys
     * evicted until a minute, then none. Read every five minutes, as the
     * Workers do, the finding stays while they are in the last half hour,
     * and is gone 30 minutes after the last one.
     */
    test("half an hour after Valkey stops evicting, its finding is gone, with no restart", () => {
      const DAY: number = 24 * 60 * 60;
      const stoppedAt: number = DAY + 20 * 60;
      let history: ValkeyCounterHistory | null = null;
      const findingsAt: Array<{ minutes: number; told: number | null }> = [];

      for (let minutes: number = 0; minutes <= 60; minutes += 5) {
        const uptime: number = DAY + minutes * 60;
        // 10 keys a minute until it stopped.
        const evictedKeys: number =
          10 * Math.floor(Math.min(uptime, stoppedAt) / 60);
        const advanced: ReturnType<typeof ValkeyCountersUtil.advance> =
          ValkeyCountersUtil.advance({
            history,
            runId: "run-1",
            now: {
              uptimeInSeconds: uptime,
              evictedKeys,
              rejectedConnections: 0,
            },
          });

        history = advanced.history;

        const found: Array<InstallationHealthFinding> =
          InstallationHealthUtil.evaluate(
            healthyFacts({
              valkeyHealth: {
                evictedKeys,
                uptimeInSeconds: uptime,
                runId: "run-1",
                counterWindow: advanced.window,
              },
            }),
          );

        findingsAt.push({
          minutes,
          told: found.length > 0 ? Number(found[0]!.values["count"]) : null,
        });
      }

      expect(findingsAt).toEqual([
        // The first reading has nothing to measure from: up for a day, it is not told.
        { minutes: 0, told: null },
        { minutes: 5, told: 50 },
        { minutes: 10, told: 100 },
        { minutes: 15, told: 150 },
        { minutes: 20, told: 200 },
        { minutes: 25, told: 200 },
        { minutes: 30, told: 200 },
        { minutes: 35, told: 150 },
        { minutes: 40, told: 100 },
        { minutes: 45, told: 50 },
        // 30 minutes after the last eviction.
        { minutes: 50, told: null },
        { minutes: 55, told: null },
        { minutes: 60, told: null },
      ]);
    });

    test("Valkey key evictions, rejected connections, and persistence failures", () => {
      const evicted: InstallationHealthFinding = only(
        healthyFacts({ valkeyHealth: { evictedKeys: 42 } }),
      );
      expect(evicted.id).toBe(InstallationHealthFindingId.ValkeyEvictions);
      expect(evicted.level).toBe(InstallationHealthLevel.Fix);
      expect(evicted.sentence).toContain("42");

      const rejectedWarn: InstallationHealthFinding = only(
        healthyFacts({ valkeyHealth: { rejectedConnections: 3 } }),
      );
      expect(rejectedWarn.id).toBe(
        InstallationHealthFindingId.ValkeyRejectedConnections,
      );
      expect(rejectedWarn.level).toBe(InstallationHealthLevel.Warn);

      const rejectedFix: InstallationHealthFinding = only(
        healthyFacts({
          valkeyHealth: {
            rejectedConnections: VALKEY_REJECTED_CONNECTIONS_FIX_COUNT,
          },
        }),
      );
      expect(rejectedFix.level).toBe(InstallationHealthLevel.Fix);

      const rdbFailed: InstallationHealthFinding = only(
        healthyFacts({ valkeyHealth: { rdbLastBgsaveStatus: "err" } }),
      );
      expect(rdbFailed.id).toBe(
        InstallationHealthFindingId.ValkeyPersistenceFailed,
      );
      expect(rdbFailed.level).toBe(InstallationHealthLevel.Fix);

      // AOF failure counts only when AOF is enabled.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            valkeyHealth: {
              rdbLastBgsaveStatus: "ok",
              isAofEnabled: false,
              aofLastWriteStatus: "err",
            },
          }),
        ),
      ).toEqual([]);

      const aofFailed: InstallationHealthFinding = only(
        healthyFacts({
          valkeyHealth: {
            rdbLastBgsaveStatus: "ok",
            isAofEnabled: true,
            aofLastWriteStatus: "err",
          },
        }),
      );
      expect(aofFailed.id).toBe(
        InstallationHealthFindingId.ValkeyPersistenceFailed,
      );
      expect(aofFailed.level).toBe(InstallationHealthLevel.Fix);
    });
  });

  describe("PostgreSQL saturation & safety traps", () => {
    /*
     * OneUptime Health's one rule (HealthThresholds, #12768): worth a look
     * where Health > Capacity says near the limit (80%; it was 75%), on
     * the Capacity page, which shows it on every edition.
     */
    test("PostgreSQL connections warn at 80% and are a Fix at 90%", () => {
      expect(POSTGRES_CONNECTIONS_WARN_PERCENT).toBe(80);
      expect(POSTGRES_CONNECTIONS_FIX_PERCENT).toBe(90);

      const warn: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            totalConnections: POSTGRES_CONNECTIONS_WARN_PERCENT,
            maxConnections: 100,
          },
        }),
      );
      expect(warn.id).toBe(InstallationHealthFindingId.PostgresConnections);
      expect(warn.level).toBe(InstallationHealthLevel.Warn);
      expect(warn.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.capacity);
      expect(warn.fixSentence).toContain("PgBouncer");

      const fix: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            totalConnections: POSTGRES_CONNECTIONS_FIX_PERCENT,
            maxConnections: 100,
          },
        }),
      );
      expect(fix.level).toBe(InstallationHealthLevel.Fix);

      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            postgresHealth: { totalConnections: 79, maxConnections: 100 },
          }),
        ),
      ).toEqual([]);
    });

    // PgBouncer's pools hold PostgreSQL's count where large installs' sit (#12913).
    test("behind PgBouncer, PostgreSQL connections are only something to fix, from 90%, with the pools' fix", () => {
      const behindPgBouncer: (
        totalConnections: number,
        installKind?: ServerInstallKind,
      ) => InstallationHealthFacts = (
        totalConnections: number,
        installKind: ServerInstallKind = ServerInstallKind.Unknown,
      ): InstallationHealthFacts => {
        return healthyFacts({
          isBehindPgBouncer: true,
          installKind: installKind,
          postgresHealth: {
            totalConnections: totalConnections,
            maxConnections: 100,
          },
        });
      };

      expect(
        InstallationHealthUtil.evaluate(
          behindPgBouncer(POSTGRES_CONNECTIONS_FIX_PERCENT - 1),
        ),
      ).toEqual([]);

      const fix: InstallationHealthFinding = only(
        behindPgBouncer(POSTGRES_CONNECTIONS_FIX_PERCENT),
      );

      expect(fix.id).toBe(InstallationHealthFindingId.PostgresConnections);
      expect(fix.level).toBe(InstallationHealthLevel.Fix);
      expect(fix.sentence).toBe(
        "PostgreSQL is using 90 of 100 connections (90%), risking connection refusal under load.",
      );
      expect(fix.fix).toBe(
        INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.both,
      );
      expect(fix.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.postgres);

      // Read as getInstallKindWords reads them: each install's own, where it has them.
      const pgBouncerFixOn: Readonly<
        Partial<Record<ServerInstallKind, string>>
      > = INSTALLATION_HEALTH_POSTGRES_CONNECTIONS_PGBOUNCER_FIX.byInstallKind;

      for (const installKind of [
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
      ] as const) {
        expect(
          only(behindPgBouncer(POSTGRES_CONNECTIONS_FIX_PERCENT, installKind))
            .fix,
        ).toBe(pgBouncerFixOn[installKind]);
      }

      // It runs PgBouncer: never told to turn it on.
      for (const installKind of [
        ServerInstallKind.Unknown,
        ServerInstallKind.DockerCompose,
        ServerInstallKind.Kubernetes,
      ]) {
        expect(
          only(behindPgBouncer(POSTGRES_CONNECTIONS_FIX_PERCENT, installKind))
            .fixSentence,
        ).not.toMatch(/enable pgbouncer|run pgbouncer|turn on pgbouncer/i);
      }
    });

    // Of waits longer than 30 seconds, for a lock that is not advisory (#12780).
    test("PostgreSQL lock waits warn once one has lasted 5 minutes and are a Fix at 5+", () => {
      const lockWaits: (
        waitingLong: number,
        waitingVeryLong: number,
      ) => InstallationHealthPostgresSnapshot = (
        waitingLong: number,
        waitingVeryLong: number,
      ): InstallationHealthPostgresSnapshot => {
        return {
          lockWaits: {
            waitingLong: waitingLong,
            waitingVeryLong: waitingVeryLong,
            longestWaitSeconds: waitingVeryLong > 0 ? 400 : 60,
            blocker: null,
            advisoryWaits: 0,
            advisoryHolder: null,
          },
        };
      };

      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({ postgresHealth: lockWaits(2, 0) }),
        ),
      ).toEqual([]);

      const warn: InstallationHealthFinding = only(
        healthyFacts({ postgresHealth: lockWaits(2, 1) }),
      );
      expect(warn.id).toBe(InstallationHealthFindingId.PostgresBlockedQueries);
      expect(warn.level).toBe(InstallationHealthLevel.Warn);

      const fix: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: lockWaits(POSTGRES_BLOCKED_QUERIES_FIX_COUNT, 0),
        }),
      );
      expect(fix.level).toBe(InstallationHealthLevel.Fix);
    });

    test("PostgreSQL XID wraparound warns at 50% and is a Fix at 75%", () => {
      const warn: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            maxXidAge: Math.round(
              (POSTGRES_XID_WRAPAROUND_LIMIT *
                POSTGRES_WRAPAROUND_WARN_PERCENT) /
                100,
            ),
          },
        }),
      );
      expect(warn.id).toBe(InstallationHealthFindingId.PostgresWraparound);
      expect(warn.level).toBe(InstallationHealthLevel.Warn);
      expect(warn.fixSentence).toContain("VACUUM FREEZE");

      const fix: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            maxXidAge: Math.round(
              (POSTGRES_XID_WRAPAROUND_LIMIT *
                POSTGRES_WRAPAROUND_FIX_PERCENT) /
                100,
            ),
          },
        }),
      );
      expect(fix.level).toBe(InstallationHealthLevel.Fix);
    });

    test("PostgreSQL read replica disconnected is a Fix; connected with fallbacks is a Warn", () => {
      const down: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            readReplica: {
              configured: true,
              connected: false,
              fallbackCount: 0,
            },
          },
        }),
      );
      expect(down.id).toBe(InstallationHealthFindingId.PostgresReadReplica);
      expect(down.level).toBe(InstallationHealthLevel.Fix);
      expect(down.fixSentence).toContain("DATABASE_READ_REPLICA_HOST");

      const fallback: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            readReplica: {
              configured: true,
              connected: true,
              fallbackCount: 7,
            },
          },
        }),
      );
      expect(fallback.id).toBe(InstallationHealthFindingId.PostgresReadReplica);
      expect(fallback.level).toBe(InstallationHealthLevel.Warn);
      expect(fallback.words).toBe(
        INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
      );
      expect(fallback.sentence).toContain("7 fallbacks");

      // Unconfigured or connected without fallbacks: silent.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            postgresHealth: {
              readReplica: {
                configured: false,
                connected: false,
                fallbackCount: 0,
              },
            },
          }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            postgresHealth: {
              readReplica: {
                configured: true,
                connected: true,
                fallbackCount: 0,
              },
            },
          }),
        ),
      ).toEqual([]);
    });

    test("PostgreSQL stripped startup parameters warn with ALTER ROLE guidance", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          postgresHealth: {
            sessionDiagnostics: {
              startupParametersStripped: true,
              lockTimeoutStripped: true,
              jitStripped: true,
              statementTimeoutStripped: false,
            },
          },
        }),
      );

      expect(finding.id).toBe(
        InstallationHealthFindingId.PostgresStartupParamsStripped,
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.sentence).toContain("lock_timeout");
      expect(finding.sentence).toContain("jit=off");
      expect(finding.fixSentence).toContain("ALTER ROLE");
      expect(finding.fixSentence).toContain("ignore_startup_parameters");
    });
  });

  describe("ClickHouse ingestion & merge pressure", () => {
    test("insert backpressure is a Fix, failed mutations Warn/Fix, too many parts Warn/Fix", () => {
      const bp: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: { isInsertBackpressureActive: true },
        }),
      );
      expect(bp.id).toBe(
        InstallationHealthFindingId.ClickhouseInsertBackpressure,
      );
      expect(bp.level).toBe(InstallationHealthLevel.Fix);
      expect(bp.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);

      const mutWarn: InstallationHealthFinding = only(
        healthyFacts({ clickhouseHealth: { failedMutations: 2 } }),
      );
      expect(mutWarn.id).toBe(
        InstallationHealthFindingId.ClickhouseFailedMutations,
      );
      expect(mutWarn.level).toBe(InstallationHealthLevel.Warn);

      const mutFix: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: {
            failedMutations: CLICKHOUSE_FAILED_MUTATIONS_FIX_COUNT,
          },
        }),
      );
      expect(mutFix.level).toBe(InstallationHealthLevel.Fix);

      const partsWarn: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: {
            maxPartsPerPartition: {
              table: "MetricItemV2",
              partition: "20261202",
              parts: CLICKHOUSE_PARTITION_PARTS_WARN_LIMIT,
            },
          },
        }),
      );
      expect(partsWarn.id).toBe(
        InstallationHealthFindingId.ClickhouseTooManyParts,
      );
      expect(partsWarn.level).toBe(InstallationHealthLevel.Warn);
      expect(partsWarn.sentence).toContain("MetricItemV2");
      expect(partsWarn.sentence).toContain("20261202");

      const partsFix: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: {
            maxPartsPerPartition: {
              table: "MetricItemV2",
              partition: "20261202",
              parts: CLICKHOUSE_PARTITION_PARTS_FIX_LIMIT,
            },
          },
        }),
      );
      expect(partsFix.level).toBe(InstallationHealthLevel.Fix);
    });
  });

  /*
   * #12765: a ClickHouse table whose Keeper session expired - Keeper down,
   * its disk full - turns read-only and ClickHouse refuses every insert
   * into it, while it still answers a ping.
   */
  describe("ClickHouse tables that refuse inserts (#12765)", () => {
    const AT: string = "2026-12-04T10:00:00.000Z";

    function replicas(
      overrides: Partial<ClickhouseReplicasState> = {},
    ): ClickhouseReplicasState {
      return {
        tables: 38,
        readOnlyTables: 0,
        sessionExpiredTables: 0,
        maxDelaySeconds: 0,
        missingReplicas: 0,
        readOnlyTableNames: [],
        ...overrides,
      };
    }

    // A healthy single node, as the doctor reads it.
    function healthyClickhouse(
      overrides: Partial<InstallationHealthClickhouseSnapshot> = {},
    ): InstallationHealthClickhouseSnapshot {
      return {
        isInsertBackpressureActive: false,
        failedMutations: 0,
        maxPartsPerPartition: null,
        replicas: replicas(),
        distributionQueue: {
          files: 0,
          failingFiles: 0,
          maxErrorCount: 0,
          failingTable: null,
        },
        keeper: { sessions: 1, expiredSessions: 0, errorCode: null },
        insertRefusals: [],
        ...overrides,
      };
    }

    test("a healthy single node says nothing, nor one whose replication could not be read", () => {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({ clickhouseHealth: healthyClickhouse() }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            clickhouseHealth: healthyClickhouse({
              replicas: null,
              distributionQueue: null,
              keeper: null,
              insertRefusals: null,
            }),
          }),
        ),
      ).toEqual([]);
    });

    test("a read-only table is something to fix, named, with the commands that bring it back", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: healthyClickhouse({
            replicas: replicas({
              readOnlyTables: 1,
              readOnlyTableNames: ["oneuptime.LogItemV3Local"],
            }),
          }),
        }),
      );

      expect(finding.id).toBe(
        InstallationHealthFindingId.ClickhouseReplicasReadOnly,
      );
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.sentence).toBe(
        "1 ClickHouse table is read-only (oneuptime.LogItemV3Local). ClickHouse refuses every insert into a read-only table, so that telemetry is not saved.",
      );
      expect(finding.plurals).toEqual({
        readOnly: {
          ...INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
          count: 1,
        },
      });
      expect(finding.fixSentence).toContain("Free ClickHouse's disk");
      expect(finding.fixSentence).toContain("SYSTEM RESTART REPLICA");
      expect(finding.fixSentence).toContain("SYSTEM RESTORE REPLICA");
      expect(finding.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      );
    });

    test("tables read-only since Keeper's session expired say so, and that ClickHouse cannot reach Keeper", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            clickhouseHealth: healthyClickhouse({
              replicas: replicas({
                readOnlyTables: 7,
                sessionExpiredTables: 7,
                readOnlyTableNames: [
                  "oneuptime.ExceptionItemV3Local",
                  "oneuptime.LogItemV3Local",
                  "oneuptime.MetricItemV3Local",
                  "oneuptime.MonitorLogV4Local",
                  "oneuptime.SpanItemV3Local",
                ],
              }),
              keeper: { sessions: 1, expiredSessions: 1, errorCode: null },
            }),
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.ClickhouseReplicasReadOnly,
        InstallationHealthFindingId.ClickhouseKeeperUnreachable,
      ]);
      expect(findings[0]!.words).toBe(
        INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
      );
      expect(findings[0]!.sentence).toBe(
        "7 ClickHouse tables are read-only (oneuptime.ExceptionItemV3Local, oneuptime.LogItemV3Local, oneuptime.MetricItemV3Local, oneuptime.MonitorLogV4Local, oneuptime.SpanItemV3Local, …) because ClickHouse lost its Keeper session. ClickHouse refuses every insert into a read-only table, so that telemetry is not saved.",
      );
      expect(findings[1]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[1]!.sentence).toBe(
        "ClickHouse cannot reach Keeper, so its tables turn read-only and it refuses every telemetry insert.",
      );
    });

    test("a ClickHouse that answers with a Keeper error cannot reach Keeper", () => {
      expect(
        only(
          healthyFacts({
            clickhouseHealth: healthyClickhouse({
              keeper: { sessions: 0, expiredSessions: 0, errorCode: "999" },
            }),
          }),
        ).id,
      ).toBe(InstallationHealthFindingId.ClickhouseKeeperUnreachable);
    });

    test("files stuck in the distributed insert queue are worth a look; files on their way are not", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: healthyClickhouse({
            distributionQueue: {
              files: 130,
              failingFiles: 120,
              maxErrorCount: 57,
              failingTable: "LogItemV3",
            },
          }),
        }),
      );

      expect(finding.id).toBe(
        InstallationHealthFindingId.ClickhouseDistributionQueue,
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.sentence).toBe(
        "ClickHouse holds 120 files of telemetry for LogItemV3 that it could not pass on to its shards, after 57 failed tries. That telemetry is not saved until they go through.",
      );
      expect(finding.fixSentence).toContain("SYSTEM FLUSH DISTRIBUTED");

      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            clickhouseHealth: healthyClickhouse({
              distributionQueue: {
                files: 40,
                failingFiles: 0,
                maxErrorCount: 0,
                failingTable: null,
              },
            }),
          }),
        ),
      ).toEqual([]);
    });

    test("an insert refused with TABLE_IS_READ_ONLY: which table, why and when, and the read-only fix", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          clickhouseHealth: healthyClickhouse({
            insertRefusals: [
              {
                table: "LogItemV3",
                code: ClickhouseInsertRefusalCode.TableIsReadOnly,
                at: AT,
              },
            ],
          }),
        }),
      );

      expect(finding.id).toBe("clickhouse-inserts-refused-242");
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.sentence).toBe(
        "ClickHouse refused inserts into Log: TABLE_IS_READ_ONLY, most recently at 2026-12-04 10:00 UTC. That telemetry was not saved.",
      );
      expect(finding.times).toEqual({ time: AT });
      expect(finding.fix).toBe(
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.ClickhouseReplicasReadOnly
        ].fix,
      );
    });

    test("each reason its own finding and fix: a full disk's for how the server was installed, Keeper's, a password's", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            serverSetup: checklist({
              installKind: ServerInstallKind.Kubernetes,
            }),
            clickhouseHealth: healthyClickhouse({
              insertRefusals: [
                {
                  table: "SpanItemV3",
                  code: ClickhouseInsertRefusalCode.AuthenticationFailed,
                  at: AT,
                },
                {
                  table: "MetricItemV3",
                  code: ClickhouseInsertRefusalCode.KeeperException,
                  at: AT,
                },
                {
                  table: "LogItemV3",
                  code: ClickhouseInsertRefusalCode.NotEnoughSpace,
                  at: AT,
                },
                {
                  table: "SpanItemV3",
                  code: ClickhouseInsertRefusalCode.NotEnoughSpace,
                  at: "2026-12-04T09:59:00.000Z",
                },
              ],
            }),
          }),
        );

      expect(
        findings.map(
          (finding: InstallationHealthFinding): [string, string | null] => {
            return [finding.id, finding.fix];
          },
        ),
      ).toEqual([
        [
          "clickhouse-inserts-refused-243",
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
        ],
        [
          "clickhouse-inserts-refused-999",
          INSTALLATION_HEALTH_WORDS[
            InstallationHealthFindingId.ClickhouseKeeperUnreachable
          ].fix,
        ],
        [
          "clickhouse-inserts-refused-516",
          INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
        ],
      ]);
      expect(findings[0]!.sentence).toBe(
        "ClickHouse refused inserts into Log, Span: NOT_ENOUGH_SPACE, most recently at 2026-12-04 10:00 UTC. That telemetry was not saved.",
      );
    });

    test("read back in a browser, a refusal keeps its time to write the reader's way, and a count its plural", () => {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: healthyFacts({
            clickhouseHealth: healthyClickhouse({
              replicas: replicas({
                readOnlyTables: 2,
                readOnlyTableNames: [
                  "oneuptime.LogItemV3Local",
                  "oneuptime.SpanItemV3Local",
                ],
              }),
              insertRefusals: [
                {
                  table: "LogItemV3",
                  code: ClickhouseInsertRefusalCode.TableIsReadOnly,
                  at: AT,
                },
              ],
            }),
          }),
          addressProof: null,
          checkedAt: AT,
        },
      );

      expect(
        InstallationHealthUtil.parseAnswer(
          JSON.parse(JSON.stringify(answer)) as unknown,
        )?.findings,
      ).toEqual(answer.findings);
    });
  });

  describe("Telemetry ClickHouse keeps past its retention (#12779)", () => {
    const BACKLOG: ClickhouseRetentionBacklog = {
      bytes: 212 * GB,
      tables: [
        {
          table: "LogItemV3Local",
          bytes: 202 * GB,
          partitions: 6,
          oldestPartitionId: "20261112",
          newestPartitionId: "20261117",
        },
        {
          table: "SpanItemV3Local",
          bytes: 10 * GB,
          partitions: 1,
          oldestPartitionId: "20261120",
          newestPartitionId: "20261120",
        },
      ],
      tableCount: 2,
      database: "oneuptime",
      cluster: "oneuptime",
    };

    function clickhouse(
      retention: ClickhouseRetentionBacklog | null | undefined,
    ): InstallationHealthClickhouseSnapshot {
      return {
        isInsertBackpressureActive: false,
        failedMutations: 0,
        maxPartsPerPartition: null,
        retention: retention,
      };
    }

    test("telemetry past its retention: a warning naming the tables, their days and the size, with the commands that free the oldest", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({ clickhouseHealth: clickhouse(BACKLOG) }),
      );

      expect(finding.id).toBe("retention-not-applied");
      expect(finding.id).toBe(InstallationHealthFindingId.RetentionNotApplied);
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.title).toBe("Telemetry past its retention");
      expect(finding.sentence).toBe(
        "ClickHouse still keeps 212\u00A0GB of telemetry it should have deleted at least two days ago, in these tables and partitions: Log 202\u00A0GB, 2026-11-12 – 2026-11-17; Span 10\u00A0GB, 2026-11-20. Its disk fills faster than the retention settings allow.",
      );
      expect(finding.fixSentence).toBe(
        "ClickHouse deletes expired telemetry in its background merges, which a nearly full disk or a failed mutation stops: fix those first. Then have ClickHouse apply the retention to each partition past it, oldest first, in clickhouse-client, and follow that in system.mutations: ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112'. To free the room at once, drop the partition instead: ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0.",
      );
      expect(finding.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
      );
      expect(finding.guidePath).toBe(
        INSTALLATION_HEALTH_GUIDES.clickhouseRetention,
      );
    });

    test("retention applied on time, unread, or not read by a server from before it, says nothing", () => {
      for (const retention of [
        { ...BACKLOG, bytes: 0, tables: [], tableCount: 0 },
        null,
        undefined,
      ]) {
        expect(
          InstallationHealthUtil.evaluate(
            healthyFacts({ clickhouseHealth: clickhouse(retention) }),
          ),
        ).toEqual([]);
      }
    });

    test("its guide is the section of the ClickHouse Disk page that says how to free it", () => {
      const [page, anchor]: Array<string> =
        INSTALLATION_HEALTH_GUIDES.clickhouseRetention.split("#");

      expect(page).toBe("/docs/self-hosted/clickhouse-disk");
      expect(
        readMarkdownHeadings(
          fs.readFileSync(
            path.join(
              REPOSITORY_ROOT,
              "packages/App/FeatureSet/Docs/Content/en/self-hosted/clickhouse-disk.md",
            ),
            "utf8",
          ),
        ).map((heading: MarkdownHeading): string => {
          return heading.anchor;
        }),
      ).toContain(anchor);
    });

    test("read back in a browser, the finding keeps its words, its commands and its guide", () => {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: healthyFacts({ clickhouseHealth: clickhouse(BACKLOG) }),
          addressProof: null,
          checkedAt: "2026-12-04T10:00:00.000Z",
        },
      );

      expect(answer.findings).toHaveLength(1);
      expect(
        InstallationHealthUtil.parseAnswer(
          JSON.parse(JSON.stringify(answer)) as unknown,
        )?.findings,
      ).toEqual(answer.findings);
    });
  });

  describe("Probe fleet per-replica issues", () => {
    test("inverted batching, ICMP unavailable, Playwright unavailable, and degraded replica findings", () => {
      const replica: ProbeReplicaDiagnostics = makeProbeReplica({
        monitoringWorkers: 25,
        monitorFetchLimit: 5,
        invertedBatching: true,
        icmpCapable: false,
        icmpError: "EPERM: operation not permitted",
        playwrightReady: false,
        playwrightError: "browser executable missing",
        monitorBatcherDroppedCount: 14,
        syntheticRejectedCount: 3,
        eventLoopMaxDriftMs: 3200,
      });

      const fleet: ProbeFleetDiagnosticsSummary = {
        probes: [
          {
            probeId: "p-1",
            probeName: "US-East",
            replicas: [replica],
            evaluation: {
              replicaCount: 1,
              healthyReplicaCount: 0,
              unhealthyReplicaCount: 1,
              issues: [
                {
                  kind: ProbeReplicaIssueKind.InvertedBatching,
                  severity: "warning",
                  instanceId: replica.instanceId,
                  hostname: replica.hostname,
                  summary: "Inverted batching",
                  recommendation: "Raise fetch limit",
                },
                {
                  kind: ProbeReplicaIssueKind.IcmpUnavailable,
                  severity: "warning",
                  instanceId: replica.instanceId,
                  hostname: replica.hostname,
                  summary: "ICMP ping unavailable: EPERM",
                  recommendation: "Grant CAP_NET_RAW",
                },
                {
                  kind: ProbeReplicaIssueKind.PlaywrightNotReady,
                  severity: "warning",
                  instanceId: replica.instanceId,
                  hostname: replica.hostname,
                  summary: "Playwright unavailable",
                  recommendation: "Check Chromium",
                },
                {
                  kind: ProbeReplicaIssueKind.BatcherDrops,
                  severity: "critical",
                  instanceId: replica.instanceId,
                  hostname: replica.hostname,
                  summary: "Dropped 14 results",
                  recommendation: "Inspect resources",
                },
              ],
              issueCountsByKind: {
                [ProbeReplicaIssueKind.InvertedBatching]: 1,
                [ProbeReplicaIssueKind.IcmpUnavailable]: 1,
                [ProbeReplicaIssueKind.PlaywrightNotReady]: 1,
                [ProbeReplicaIssueKind.BatcherDrops]: 1,
              },
            },
          },
        ],
        totalReplicaCount: 1,
        unhealthyReplicaCount: 1,
        issueCountsByKind: {
          [ProbeReplicaIssueKind.InvertedBatching]: 1,
          [ProbeReplicaIssueKind.IcmpUnavailable]: 1,
          [ProbeReplicaIssueKind.PlaywrightNotReady]: 1,
          [ProbeReplicaIssueKind.BatcherDrops]: 1,
        },
      };

      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({ probeFleetDiagnostics: fleet }),
        );

      expect(ids(findings)).toEqual([
        `${InstallationHealthFindingId.ProbeInvertedBatching}-p-1`,
        `${InstallationHealthFindingId.ProbeIcmpUnavailable}-p-1`,
        `${InstallationHealthFindingId.ProbePlaywrightUnavailable}-p-1`,
        // One for each kind of trouble, named for it (#12791).
        `${InstallationHealthFindingId.ProbeReplicaDegraded}-dropped-results-p-1`,
      ]);

      for (const finding of findings) {
        expect(finding.level).toBe(InstallationHealthLevel.Warn);
        expect(finding.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.probes);
        expect(finding.sentence).toContain("US-East");
      }

      expect(findings[0]!.sentence).toContain("25");
      expect(findings[0]!.sentence).toContain("5");
      expect(findings[1]!.fixSentence).toContain("CAP_NET_RAW");
      expect(findings[2]!.fixSentence).toContain("/dev/shm");
      // The copy it was on, how many results it lost, and where to read why.
      expect(findings[3]!.sentence).toBe(
        "Probe US-East dropped 14 check results it could not hand to OneUptime, on probe-pod-1: their monitors missed those checks.",
      );
      expect(findings[3]!.fixSentence).toContain("the probe's log says which");
    });
  });

  describe("Runtime config, TLS, License, Sending & Proxy traps", () => {
    test("shared visitor addresses warn, and link their guide rather than a page that is not about them", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          sharedVisitorAddresses: [{ address: "10.0.0.1", people: 6 }],
        }),
      );
      expect(finding.id).toBe(
        InstallationHealthFindingId.SharedVisitorAddresses,
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.sentence).toContain("10.0.0.1");
      expect(finding.fixSentence).toContain("TRUSTED_PROXY_HOPS");
      // /admin/settings/host draws Settings > Authentication (#12791).
      expect(finding.adminPath).toBe(null);
      expect(finding.guidePath).toBe(
        ONEUPTIME_HEALTH_GUIDES.sharedVisitorAddress,
      );
    });

    test("insecure TLS bypass, shipped encryption secret (non-dev only), and invalid env vars", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isTlsVerifyDisabled: true,
              isEncryptionSecretShipped: true,
              isDevelopment: false,
              invalidEnvVars: ["POSTGRES_PORT", "REDIS_PORT"],
            },
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.InsecureTlsBypass,
        InstallationHealthFindingId.ShippedEncryptionSecret,
        InstallationHealthFindingId.InvalidEnvironmentConfig,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
      /*
       * The setting that trusts a certificate authority on each install,
       * never NODE_EXTRA_CA_CERTS, which config.env does not pass (#12974).
       */
      expect(findings[0]!.fixSentence).toContain(
        "TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes",
      );
      /*
       * Its section of the OneUptime Health page (#12794), which names that
       * setting too and links the whole guide (#12974).
       */
      expect(findings[0]!.guidePath).toBe(
        ONEUPTIME_HEALTH_GUIDES.tlsCertificateVerification,
      );
      expect(findings[1]!.level).toBe(InstallationHealthLevel.Fix);
      /*
       * On a running install, a new value alone makes every stored
       * credential unreadable: the fix names the rotation (#12875).
       */
      expect(findings[1]!.fixSentence).toBe(
        "On an install that already stores credentials, rotate it with npm run rotate-encryption-secret (Docker Compose) or the rotation Job (Kubernetes): changing the value alone makes stored credentials unreadable.",
      );
      expect(findings[2]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[2]!.sentence).toContain("POSTGRES_PORT, REDIS_PORT");

      // Shipped encryption secret is silent in development/test mode.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isEncryptionSecretShipped: true,
              isDevelopment: true,
            },
          }),
        ),
      ).toEqual([]);
    });

    // #12974: your own certificate authorities, read from the runtime config.
    test("the TLS bypass and your own certificate authority that expired, each with the setting for its install", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            installKind: ServerInstallKind.Kubernetes,
            runtimeConfig: {
              isTlsVerifyDisabled: true,
              trustedCaCertificates: {
                certificates: [
                  {
                    subject: "CN=Example Corp Root CA",
                    expiresAt: "2026-12-01T00:00:00.000Z",
                    daysUntilExpiry: -3,
                    fingerprint: "AB:CD:EF:01:23:45:67:89:AB",
                  },
                ],
                problem: null,
              },
            },
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.InsecureTlsBypass,
        `${InstallationHealthFindingId.TrustedCaCertificateExpiry}-abcdef0123456789`,
      ]);
      expect(findings[0]!.fixSentence).toBe(
        "Set ssl.skipVerification to false and remove any NODE_TLS_REJECT_UNAUTHORIZED from extraEnv. To trust your own certificate authority, give it in ssl.trustedCaBundle, then run helm upgrade.",
      );
      expect(findings[1]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[1]!.fixSentence).toContain("ssl.trustedCaBundle");

      // Certificates with more than 30 days left say nothing.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              trustedCaCertificates: {
                certificates: [
                  {
                    subject: "CN=Example Corp Root CA",
                    expiresAt: "2030-01-01T00:00:00.000Z",
                    daysUntilExpiry: 1_100,
                    fingerprint: "AB:CD",
                  },
                ],
              },
            },
          }),
        ),
      ).toEqual([]);
    });

    /*
     * #12836: config.env files made before 18.1.0 hold
     * TELEMETRY_WAIT_FOR_ASYNC_INSERT=false, and Helm values files copied
     * from the chart then hold telemetryWaitForAsyncInsert: false.
     */
    test("telemetry writes acknowledged before ClickHouse stores them are worth a look, with the setting on Compose and Helm", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({ runtimeConfig: { isTelemetryFireAndForget: true } }),
      );

      expect(finding.id).toBe(
        InstallationHealthFindingId.TelemetryFireAndForget,
      );
      // Scripts/Install/ChangedDefaults.js names it so.
      expect(finding.id).toBe("telemetry-fire-and-forget");
      expect(finding.level).toBe(InstallationHealthLevel.Warn);
      expect(finding.title).toBe("Telemetry writes");
      expect(finding.sentence).toBe(
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT is off, so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost.",
      );
      expect(finding.fixSentence).toContain(
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true in config.env",
      );
      expect(finding.fixSentence).toContain(
        "telemetryWaitForAsyncInsert to true in your Helm values",
      );
      expect(finding.guidePath).toBe(
        INSTALLATION_HEALTH_GUIDES.changedDefaults,
      );
      expect(INSTALLATION_HEALTH_GUIDES.changedDefaults).toBe(
        "/docs/installation/upgrading#settings-whose-default-changed",
      );

      // Acknowledged once stored, or not said: nothing.
      for (const isTelemetryFireAndForget of [false, undefined]) {
        expect(
          InstallationHealthUtil.evaluate(
            healthyFacts({ runtimeConfig: { isTelemetryFireAndForget } }),
          ),
        ).toEqual([]);
      }
    });

    test("ENCRYPTION_SECRET that is not the key the database was encrypted with is a Fix, in the issue's words, with its guide (#12874)", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: { encryptionKeyCheck: "mismatch" },
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.EncryptionSecretMismatch,
      ]);

      const finding: InstallationHealthFinding = findings[0]!;

      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.title).toBe("Encryption secret");
      expect(finding.sentence).toBe(
        "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
      );
      expect(finding.fixSentence).toBe(
        "Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store).",
      );
      expect(finding.guidePath).toBe(
        INSTALLATION_HEALTH_GUIDES.encryptionSecretMismatch,
      );

      // In development too: the data is unreadable wherever it runs.
      expect(
        ids(
          InstallationHealthUtil.evaluate(
            healthyFacts({
              runtimeConfig: {
                encryptionKeyCheck: "mismatch",
                isDevelopment: true,
              },
            }),
          ),
        ),
      ).toEqual([InstallationHealthFindingId.EncryptionSecretMismatch]);
    });

    test("ENCRYPTION_SECRET that matches is no finding; one that could not be checked is a warning while PostgreSQL answers (#12874)", () => {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: { encryptionKeyCheck: "matches" },
          }),
        ),
      ).toEqual([]);

      const unchecked: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: { encryptionKeyCheck: "unknown" },
          }),
        );

      expect(ids(unchecked)).toEqual([
        InstallationHealthFindingId.EncryptionSecretUnchecked,
      ]);
      expect(unchecked[0]!.level).toBe(InstallationHealthLevel.Warn);
      expect(unchecked[0]!.sentence).toBe(
        "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with.",
      );

      // PostgreSQL down says so itself; this would only repeat it.
      expect(
        ids(
          InstallationHealthUtil.evaluate(
            healthyFacts({
              isPostgresConnected: false,
              runtimeConfig: { encryptionKeyCheck: "unknown" },
            }),
          ),
        ),
      ).not.toContain(InstallationHealthFindingId.EncryptionSecretUnchecked);
    });

    /*
     * #12774: what the app says once at boot of its secrets and incoming
     * email, on the card too, by the setting's name.
     */
    test("a REGISTER_PROBE_KEY OneUptime refuses is something to fix: no global probe can register, and the fix says where to set it on each install", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({ runtimeConfig: { isRegisterProbeKeyShipped: true } }),
      );

      expect(finding.id).toBe("shipped-probe-key");
      expect(finding.level).toBe(InstallationHealthLevel.Fix);
      expect(finding.title).toBe("Global probe registration");
      expect(finding.sentence).toBe(
        "REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository, so OneUptime refuses it and no probe can register as a global probe.",
      );
      expect(finding.fixSentence).toContain("in config.env and run npm start");
      expect(finding.fixSentence).toContain(
        "as registerProbeKey in your Helm values and run helm upgrade",
      );
      expect(finding.guidePath).toBe(
        "/docs/self-hosted/secrets#register_probe_key",
      );
    });

    test("once an admin chose to do without global probes, a refused REGISTER_PROBE_KEY is only worth a look", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: { isRegisterProbeKeyShipped: true },
            serverSetup: checklist({
              globalProbes: { total: 0, reporting: 0 },
              choices: {
                choices: {
                  [ServerSetupCheckId.Probes]: {
                    kind: ServerSetupChoiceKind.Skipped,
                    at: EARLIER,
                    byUserId: null,
                  },
                },
                hiddenBy: {},
              },
            }),
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.ShippedProbeKey,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);

      // Expected while the step is open: none reporting is the refusal's doing.
      const open: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: { isRegisterProbeKeyShipped: true },
            serverSetup: checklist({
              globalProbes: { total: 1, reporting: 0 },
            }),
          }),
        );

      expect(
        open.find((entry: InstallationHealthFinding): boolean => {
          return entry.id === InstallationHealthFindingId.ShippedProbeKey;
        })?.level,
      ).toBe(InstallationHealthLevel.Fix);

      // The checklist unread: expected, as both installs run global probes.
      expect(
        only(
          healthyFacts({
            runtimeConfig: { isRegisterProbeKeyShipped: true },
            serverSetup: null,
          }),
        ).level,
      ).toBe(InstallationHealthLevel.Fix);
    });

    test("a refused ONEUPTIME_SECRET and public datastore passwords are worth a look, naming the settings and never a value", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isClusterKeyShipped: true,
              shippedDatastorePasswords: [
                "DATABASE_PASSWORD",
                " CLICKHOUSE_PASSWORD ",
                "DATABASE_PASSWORD",
                // A value handed over by mistake is never shown.
                "please-change-this-to-random-value",
                "",
              ],
            },
          }),
        );

      expect(ids(findings)).toEqual([
        InstallationHealthFindingId.ShippedClusterKey,
        InstallationHealthFindingId.ShippedDatastorePassword,
      ]);

      const clusterKey: InstallationHealthFinding = findings[0]!;

      expect(clusterKey.level).toBe(InstallationHealthLevel.Warn);
      expect(clusterKey.title).toBe("Cluster key");
      expect(clusterKey.sentence).toContain("ONEUPTIME_SECRET");
      expect(clusterKey.fixSentence).toContain(
        "as oneuptimeSecret in your Helm values and run helm upgrade",
      );
      expect(clusterKey.guidePath).toBe(
        "/docs/self-hosted/secrets#oneuptime_secret",
      );

      const passwords: InstallationHealthFinding = findings[1]!;

      expect(passwords.level).toBe(InstallationHealthLevel.Warn);
      expect(passwords.values).toEqual({
        settings: "DATABASE_PASSWORD, CLICKHOUSE_PASSWORD",
      });
      expect(passwords.sentence).toBe(
        "These datastore passwords still hold a value shipped in the OneUptime repository, which is public: DATABASE_PASSWORD, CLICKHOUSE_PASSWORD.",
      );
      expect(JSON.stringify(findings)).not.toContain("please-change-this");
      expect(passwords.guidePath).toBe(
        "/docs/self-hosted/secrets#datastore-passwords",
      );

      // Nothing to name, nothing to say.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isClusterKeyShipped: false,
              shippedDatastorePasswords: ["not a setting"],
            },
          }),
        ),
      ).toEqual([]);
    });

    test("incoming email with no webhook secret is something to fix: every email is refused, in development too", () => {
      for (const isDevelopment of [false, true]) {
        const finding: InstallationHealthFinding = only(
          healthyFacts({
            runtimeConfig: { isInboundEmailSecretMissing: true, isDevelopment },
          }),
        );

        expect(finding.id).toBe("inbound-email-secret-missing");
        expect(finding.level).toBe(InstallationHealthLevel.Fix);
        expect(finding.title).toBe("Incoming email");
        expect(finding.sentence).toBe(
          "INBOUND_EMAIL_DOMAIN is set, but INBOUND_EMAIL_WEBHOOK_SECRET is unset, blank or a placeholder, so OneUptime refuses every email delivered to the inbound domain: none reaches an Incoming Email monitor or a workflow.",
        );
        expect(finding.fixSentence).toContain(
          "as inboundEmail.webhookSecret in your Helm values and run helm upgrade",
        );
        expect(finding.guidePath).toBe(
          "/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime",
        );
      }
    });

    test("the secrets the app says at boot are silent in development, as the encryption secret is, and say nothing from a server from before them", () => {
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isRegisterProbeKeyShipped: true,
              isClusterKeyShipped: true,
              shippedDatastorePasswords: ["DATABASE_PASSWORD"],
              isDevelopment: true,
            },
          }),
        ),
      ).toEqual([]);

      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            runtimeConfig: {
              isRegisterProbeKeyShipped: false,
              isClusterKeyShipped: false,
              shippedDatastorePasswords: [],
              isInboundEmailSecretMissing: false,
            },
          }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(healthyFacts({ runtimeConfig: {} })),
      ).toEqual([]);
    });

    test("TLS certificates: expired (Fix), repeated ACME renewal failures (Fix), expiring soon (Warn)", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            tlsCertificateIssues: [
              {
                domain: "expired.example.com",
                status: "expired",
                daysUntilExpiry: -2,
                recentOrderFailures: 0,
              },
              {
                domain: "failing.example.com",
                status: "healthy",
                daysUntilExpiry: 40,
                recentOrderFailures: TLS_CERT_REPEATED_FAILURE_FIX_COUNT,
              },
              {
                domain: "soon.example.com",
                status: "expiring_soon",
                daysUntilExpiry: 5,
                recentOrderFailures: 0,
              },
              {
                domain: "ok.example.com",
                status: "healthy",
                daysUntilExpiry: 60,
                recentOrderFailures: 0,
              },
            ],
          }),
        );

      expect(ids(findings)).toEqual([
        `${InstallationHealthFindingId.TlsCertificateExpiry}-expired.example.com`,
        `${InstallationHealthFindingId.TlsCertificateExpiry}-failing.example.com`,
        `${InstallationHealthFindingId.TlsCertificateExpiry}-soon.example.com`,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[1]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[1]!.words).toBe(
        INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
      );
      expect(findings[2]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[2]!.words).toBe(INSTALLATION_HEALTH_TLS_EXPIRING_WORDS);
      expect(findings[2]!.sentence).toContain("5 days");
    });

    test("TLS certificates: tenant custom domains (isPrimaryHost: false) never generate master admin findings (#13012)", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            tlsCertificateIssues: [
              {
                domain: "status.company.com",
                isPrimaryHost: false,
                status: "expired",
                daysUntilExpiry: -5,
                recentOrderFailures: 10,
              },
              {
                domain: "dashboard.company.com",
                isPrimaryHost: false,
                status: "expiring_soon",
                daysUntilExpiry: 3,
                recentOrderFailures: 4,
              },
              {
                domain: "oneuptime.example.com",
                isPrimaryHost: true,
                status: "expired",
                daysUntilExpiry: -1,
                recentOrderFailures: 0,
              },
            ],
          }),
        );

      expect(ids(findings)).toEqual([
        `${InstallationHealthFindingId.TlsCertificateExpiry}-oneuptime.example.com`,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
      expect(findings[0]!.sentence).toContain("oneuptime.example.com");
      /*
       * /admin/settings/host draws Settings > Authentication, which says
       * nothing of it: it links no page, and its guide says how (#12791).
       */
      expect(findings[0]!.adminPath).toBe(null);

      // When only custom domains have expired certs, master admin health stays clean.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            tlsCertificateIssues: [
              {
                domain: "status.company.com",
                isPrimaryHost: false,
                status: "expired",
                daysUntilExpiry: -10,
                recentOrderFailures: 5,
              },
            ],
          }),
        ),
      ).toEqual([]);
    });

    test("Enterprise license: expired (Fix), grace (Fix), expiring soon (Warn), silent on Community and Cloud", () => {
      const expired: InstallationHealthFinding = only(
        healthyFacts({
          enterpriseLicense: {
            isEnterpriseLoaded: true,
            isBillingEnabled: false,
            status: "expired",
          },
        }),
      );
      expect(expired.id).toBe(
        InstallationHealthFindingId.EnterpriseLicenseExpiring,
      );
      expect(expired.level).toBe(InstallationHealthLevel.Fix);
      expect(expired.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.license);

      const grace: InstallationHealthFinding = only(
        healthyFacts({
          enterpriseLicense: {
            isEnterpriseLoaded: true,
            isBillingEnabled: false,
            status: "grace",
            daysUntilExpiry: 3,
          },
        }),
      );
      expect(grace.level).toBe(InstallationHealthLevel.Fix);
      expect(grace.words).toBe(INSTALLATION_HEALTH_LICENSE_GRACE_WORDS);
      expect(grace.sentence).toContain("3 days");

      const expiring: InstallationHealthFinding = only(
        healthyFacts({
          enterpriseLicense: {
            isEnterpriseLoaded: true,
            isBillingEnabled: false,
            status: "valid",
            daysUntilExpiry: ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS,
          },
        }),
      );
      expect(expiring.level).toBe(InstallationHealthLevel.Warn);
      expect(expiring.words).toBe(INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS);

      // Community Edition, Cloud (billing enabled), or healthy (>14d): silent.
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            enterpriseLicense: {
              isEnterpriseLoaded: false,
              status: "expired",
            },
          }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            enterpriseLicense: {
              isEnterpriseLoaded: true,
              isBillingEnabled: true,
              status: "expired",
            },
          }),
        ),
      ).toEqual([]);
      expect(
        InstallationHealthUtil.evaluate(
          healthyFacts({
            enterpriseLicense: {
              isEnterpriseLoaded: true,
              isBillingEnabled: false,
              status: "valid",
              daysUntilExpiry: ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS + 1,
            },
          }),
        ),
      ).toEqual([]);
    });

    test("extended sending channels failing (WhatsApp & Telegram) link to their settings pages", () => {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          healthyFacts({
            extendedSendingChannels: [
              {
                channel: "whatsapp",
                state: ServerSendingState.Failing,
                lastFailure: "401 Unauthorized",
              },
              {
                channel: "telegram",
                state: ServerSendingState.Failing,
                lastFailure: "403 Forbidden",
              },
              {
                channel: "slack",
                state: ServerSendingState.Working,
              },
            ],
          }),
        );

      expect(ids(findings)).toEqual([
        `${InstallationHealthFindingId.ExtendedSendingChannelFailing}-whatsapp`,
        `${InstallationHealthFindingId.ExtendedSendingChannelFailing}-telegram`,
      ]);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[0]!.sentence).toContain("WhatsApp");
      expect(findings[0]!.sentence).toContain("401 Unauthorized");
      expect(findings[0]!.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.whatsapp,
      );
      expect(findings[1]!.sentence).toContain("Telegram");
      expect(findings[1]!.adminPath).toBe(
        INSTALLATION_HEALTH_ADMIN_PATHS.telegram,
      );
    });

    test("a failing messaging channel says since when, in the reader's zone, when the server says (#12951)", () => {
      const finding: InstallationHealthFinding = only(
        healthyFacts({
          extendedSendingChannels: [
            {
              channel: "telegram",
              state: ServerSendingState.Failing,
              lastFailure: "Unauthorized",
              failingSince: EARLIER,
            },
          ],
        }),
      );

      expect(finding.words).toBe(
        INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
      );
      expect(finding.times).toEqual({ since: EARLIER });
      expect(finding.sentence).toBe(
        "Telegram notifications have been failing since 2026-11-10 09:30 UTC: Unauthorized",
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);

      // An older server, or a time that is none: said as before, without it.
      for (const failingSince of [undefined, null, "not a time"]) {
        const older: InstallationHealthFinding = only(
          healthyFacts({
            extendedSendingChannels: [
              {
                channel: "telegram",
                state: ServerSendingState.Failing,
                lastFailure: "Unauthorized",
                failingSince: failingSince,
              },
            ],
          }),
        );

        expect(older.words).not.toBe(
          INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
        );
        expect(older.times).toBeUndefined();
        expect(older.sentence).toContain("Unauthorized");
      }

      // And it survives the trip to the doctor and back.
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: healthyFacts({
            extendedSendingChannels: [
              {
                channel: "whatsapp",
                state: ServerSendingState.Failing,
                lastFailure: "Invalid token",
                failingSince: EARLIER,
              },
            ],
          }),
          addressProof: null,
          checkedAt: EARLIER,
        },
      );

      expect(
        InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
      ).toEqual(answer);
    });

    test("a messaging channel whose credentials were refused when they were checked says when, in the reader's zone (#12949)", () => {
      const CHECKED: string = "2026-11-11T07:00:00.000Z";
      const facts: InstallationHealthFacts = healthyFacts({
        extendedSendingChannels: [
          {
            channel: "telegram",
            state: ServerSendingState.Failing,
            lastFailure:
              "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
            failingSince: EARLIER,
            isCredentialsRefused: true,
            credentialsCheckedAt: CHECKED,
          },
        ],
      });
      const finding: InstallationHealthFinding = only(facts);

      expect(finding.words).toBe(
        INSTALLATION_HEALTH_MESSAGING_CHANNEL_CREDENTIALS_REFUSED_WORDS,
      );
      expect(finding.times).toEqual({ checkedAt: CHECKED });
      expect(finding.sentence).toBe(
        "Telegram refused this server's credentials when they were checked on 2026-11-11 07:00 UTC: Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
      );
      expect(finding.level).toBe(InstallationHealthLevel.Warn);

      // A time that is none: since when it fails, as before.
      const older: InstallationHealthFinding = only(
        healthyFacts({
          extendedSendingChannels: [
            {
              channel: "telegram",
              state: ServerSendingState.Failing,
              lastFailure: "Unauthorized",
              failingSince: EARLIER,
              isCredentialsRefused: true,
              credentialsCheckedAt: "not a time",
            },
          ],
        }),
      );

      expect(older.words).toBe(
        INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
      );

      // And it survives the trip to the doctor and back.
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        { facts: facts, addressProof: null, checkedAt: EARLIER },
      );

      expect(
        InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
      ).toEqual(answer);
    });

    test("getAnswer records all new checks and parseAnswer round-trips every Day 2 finding", () => {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: healthyFacts({
            isQueueValkeySeparate: true,
            isQueueValkeyConnected: true,
            valkeyHealth: { maxMemoryPolicy: "allkeys-lru" },
            postgresHealth: { totalConnections: 95, maxConnections: 100 },
            clickhouseHealth: { isInsertBackpressureActive: true },
            probeFleetDiagnostics: {
              probes: [],
              totalReplicaCount: 0,
              unhealthyReplicaCount: 0,
              issueCountsByKind: {},
            },
            runtimeConfig: { isTlsVerifyDisabled: true },
            tlsCertificateIssues: [
              {
                domain: "status.example.com",
                status: "expiring_soon",
                daysUntilExpiry: 7,
                recentOrderFailures: 0,
              },
            ],
            enterpriseLicense: {
              isEnterpriseLoaded: true,
              isBillingEnabled: false,
              status: "valid",
              daysUntilExpiry: 10,
            },
            extendedSendingChannels: [
              {
                channel: "whatsapp",
                state: ServerSendingState.Failing,
                lastFailure: "Invalid token",
              },
            ],
          }),
          addressProof: null,
          checkedAt: EARLIER,
        },
      );

      expect(answer.checked).toEqual(
        expect.arrayContaining([
          InstallationHealthCheck.QueueValkey,
          InstallationHealthCheck.ValkeyHealth,
          InstallationHealthCheck.PostgresHealth,
          InstallationHealthCheck.ClickhouseHealth,
          InstallationHealthCheck.ProbeFleet,
          InstallationHealthCheck.RuntimeConfig,
          InstallationHealthCheck.TlsCertificates,
          InstallationHealthCheck.EnterpriseLicense,
          InstallationHealthCheck.ExtendedSendingChannels,
        ]),
      );

      const roundTripped: InstallationHealthAnswer | null =
        InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

      expect(roundTripped).toEqual(answer);
    });
  });
});

/*
 * ONE VIEW OF EVERY PROCESS'S SETTINGS, AND OF EVERY GLOBAL PROBE'S RELEASE
 * (#12772): the runtime checks name the processes they apply to, from what
 * each says of its settings, whichever process answers; and a global probe
 * a minor release or more from the server's, or whose replicas run
 * different releases, is worth a look.
 */

const NOT_SHIPPED: ProcessConfig = {
  isTlsVerifyDisabled: false,
  isEncryptionSecretShipped: false,
  isDevelopment: false,
  invalidEnvVars: [],
  fingerprints: {},
};

function runningProcess(
  overrides: Partial<ProcessRunning> = {},
): ProcessRunning {
  return {
    bootId: "app-now",
    hostname: "oneuptime-app-1",
    role: "all",
    version: "14.0.108",
    startedAt: "2026-11-08T09:30:00.000Z",
    reportedAt: EARLIER,
    heapUsedBytes: 100 * 1000 * 1000,
    heapLimitBytes: 2000 * 1000 * 1000,
    rssBytes: 300 * 1000 * 1000,
    memoryLimitBytes: null,
    longestGcPauseMs: null,
    samples: [],
    build: null,
    config: NOT_SHIPPED,
    uncleanRestartsLastHour: 0,
    ...overrides,
  };
}

function withProcesses(
  running: Array<ProcessRunning>,
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return healthyFacts({
    processes: {
      checkedAt: EARLIER,
      installKind: "kubernetes",
      running: running,
      ended: [],
      missingRoles: [],
    },
    ...overrides,
  });
}

const WORKER_PROCESS: Partial<ProcessRunning> = {
  bootId: "worker-now",
  hostname: "oneuptime-worker-1",
  role: "worker",
};

describe("the runtime checks, in every process (#12772)", () => {
  test("a TLS bypass set only on a worker shows even when an app pod answers, naming the worker", () => {
    const finding: InstallationHealthFinding = only(
      withProcesses(
        [
          runningProcess(),
          runningProcess({
            ...WORKER_PROCESS,
            config: { ...NOT_SHIPPED, isTlsVerifyDisabled: true },
          }),
        ],
        // The app pod that answers has no bypass of its own.
        { runtimeConfig: { isTlsVerifyDisabled: false } },
      ),
    );

    expect(finding).toMatchObject({
      id: InstallationHealthFindingId.InsecureTlsBypass,
      level: InstallationHealthLevel.Fix,
      title:
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.InsecureTlsBypass]
          .title,
      words: INSTALLATION_HEALTH_PROCESS_CONFIG_WORDS.tlsBypass,
      /*
       * /admin/settings/host draws Settings > Authentication, which says
       * nothing of it: it links no page, and its guide says how (#12791).
       */
      adminPath: null,
      guidePath: ONEUPTIME_HEALTH_GUIDES.tlsCertificateVerification,
    });
    expect(finding.sentence).toBe(
      "NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS certificate verification for all outbound HTTPS connections of these processes: worker (oneuptime-worker-1).",
    );
    /*
     * The setting that trusts a certificate authority on each install,
     * never NODE_EXTRA_CA_CERTS, which config.env does not pass (#12974).
     */
    expect(finding.fixSentence).toContain(
      "TRUSTED_CA_CERTIFICATES_FILE in config.env on Docker Compose, ssl.trustedCaBundle on Kubernetes",
    );
    expect(finding.fixSentence).not.toContain("NODE_EXTRA_CA_CERTS");
  });

  test("an invalid whole number set only in the worker's settings is in the Environment configuration finding, naming the worker role", () => {
    const finding: InstallationHealthFinding = only(
      withProcesses(
        [
          runningProcess(),
          runningProcess({
            ...WORKER_PROCESS,
            config: {
              ...NOT_SHIPPED,
              invalidEnvVars: ["DATABASE_MAX_OPEN_CONNECTIONS"],
            },
          }),
        ],
        { runtimeConfig: { invalidEnvVars: [] } },
      ),
    );

    expect(finding.id).toBe(
      InstallationHealthFindingId.InvalidEnvironmentConfig,
    );
    expect(finding.title).toBe("Environment configuration");
    expect(finding.sentence).toBe(
      "Invalid environment variable values fell back to defaults: DATABASE_MAX_OPEN_CONNECTIONS (worker).",
    );
    // Each links its row in Settings > Configuration (#12880).
    expect(finding.links).toEqual([
      {
        text: "DATABASE_MAX_OPEN_CONNECTIONS",
        adminPath:
          "/admin/settings/configuration#DATABASE_MAX_OPEN_CONNECTIONS",
      },
    ]);
  });

  test("a check that applies to every process names none, and the answering process's own still counts without them", () => {
    const shipped: ProcessConfig = {
      ...NOT_SHIPPED,
      isEncryptionSecretShipped: true,
    };
    const everywhere: InstallationHealthFinding = only(
      withProcesses([
        runningProcess({ config: shipped }),
        runningProcess({ ...WORKER_PROCESS, config: shipped }),
      ]),
    );

    expect(everywhere.words).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.ShippedEncryptionSecret
      ].words,
    );

    // Valkey away: the answering process alone, as before.
    const answering: InstallationHealthFacts = healthyFacts({
      runtimeConfig: {
        isTlsVerifyDisabled: true,
        invalidEnvVars: ["DATABASE_STATEMENT_TIMEOUT_MS"],
      },
    });

    delete answering.processes;

    expect(
      InstallationHealthUtil.evaluate(answering).map(
        (finding: InstallationHealthFinding): string => {
          return finding.sentence;
        },
      ),
    ).toEqual([
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.InsecureTlsBypass]
        .words,
      "Invalid environment variable values fell back to defaults: DATABASE_STATEMENT_TIMEOUT_MS.",
    ]);

    // A process in development says nothing of a shipped secret.
    expect(
      InstallationHealthUtil.evaluate(
        withProcesses([
          runningProcess({ config: { ...shipped, isDevelopment: true } }),
        ]),
      ),
    ).toEqual([]);
  });
});

describe("a global probe on another release (#12772)", () => {
  const SERVER_VERSION: InstallationHealthFacts["version"] = {
    current: "18.4.0",
    latest: "18.4.0",
    isUpdateAvailable: false,
    isUpdateCheckDisabled: false,
  };

  // The server has run 18.4.0 for two days, its probes as they report.
  function releaseFacts(
    probes: Array<{ probeId: string; name: string; version: string | null }>,
    replicas: Array<ProbeReplicaDiagnostics> = [],
  ): InstallationHealthFacts {
    return withProcesses([runningProcess({ version: "18.4.0" })], {
      version: SERVER_VERSION,
      globalProbeReleases: {
        checkedAt: EARLIER,
        installKind: "kubernetes",
        probes: probes,
      },
      probeFleetDiagnostics: {
        probes: [
          {
            probeId: "probe-eu",
            probeName: "Probe-EU",
            replicas: replicas,
            evaluation: {
              replicaCount: replicas.length,
              healthyReplicaCount: replicas.length,
              unhealthyReplicaCount: 0,
              issues: [],
              issueCountsByKind: {},
            },
          },
        ],
        totalReplicaCount: replicas.length,
        unhealthyReplicaCount: 0,
        issueCountsByKind: {},
      },
    });
  }

  test("a connected global probe one minor release behind is worth a look, naming both releases and how to update it here", () => {
    const finding: InstallationHealthFinding = only(
      releaseFacts([
        { probeId: "probe-eu", name: "Probe-EU", version: "18.3.2" },
      ]),
    );

    expect(finding).toMatchObject({
      id: "global-probe-release-probe-eu",
      level: InstallationHealthLevel.Warn,
      title: "Global probe release",
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.versions,
      guidePath: INSTALLATION_HEALTH_GUIDES.versions,
    });
    expect(finding.sentence).toBe(
      "Global probe Probe-EU runs 18.3.2; this OneUptime runs 18.4.0.",
    );
    expect(finding.fixSentence).toBe(
      "Run helm upgrade, and check that the probe's new pods start: kubectl rollout status deployment for the probe. A probe you started yourself: pull oneuptime/probe:18.4.0 and start it again.",
    );
  });

  test("two replicas of one global probe on different releases are named", () => {
    const finding: InstallationHealthFinding = only(
      releaseFacts(
        [{ probeId: "probe-eu", name: "Probe-EU", version: "18.4.0" }],
        [
          makeProbeReplica({
            hostname: "probe-eu-7d9f",
            reportedVersion: "18.4.0",
            reportedAt: EARLIER,
            uptimeSeconds: 2 * 3600,
          }),
          makeProbeReplica({
            hostname: "probe-eu-5c2a",
            reportedVersion: "18.3.2",
            reportedAt: EARLIER,
            uptimeSeconds: 9 * 3600,
          }),
        ],
      ),
    );

    expect(finding.sentence).toBe(
      "The replicas of global probe Probe-EU run different releases: probe-eu-5c2a 18.3.2, probe-eu-7d9f 18.4.0. This OneUptime runs 18.4.0.",
    );
  });

  test("bundled probes on the server's release, or a patch apart, are no finding", () => {
    expect(
      InstallationHealthUtil.evaluate(
        releaseFacts([
          { probeId: "probe-eu", name: "Probe-EU", version: "18.4.0" },
          { probeId: "probe-us", name: "Probe-US", version: "18.4.1" },
        ]),
      ),
    ).toEqual([]);
  });

  test("unread, the probes' releases leave the answer as it was", () => {
    const facts: InstallationHealthFacts = releaseFacts([
      { probeId: "probe-eu", name: "Probe-EU", version: "17.0.0" },
    ]);

    delete facts.globalProbeReleases;

    expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);
  });
});
