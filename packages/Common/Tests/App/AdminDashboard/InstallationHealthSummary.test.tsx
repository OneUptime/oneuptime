import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * WHAT NEEDS ATTENTION, AT THE TOP OF ONEUPTIME HEALTH (#6826).
 *
 * The Admin Dashboard shows the findings `npm run doctor` prints, in every
 * edition: worst first, each with its fix, a step of the server setup
 * checklist sending the admin to /admin/setup, a finding with a page of its
 * own linking it, a guide opening in a new tab. A healthy server says so in
 * one line, and a read that fails says so rather than drawing nothing. In
 * every language the Admin Dashboard speaks.
 *
 * With the Workers' record (#12786): each finding says since when it has
 * been there and how often it was there in the last 7 days, what cleared in
 * the last 24 hours is listed under the findings, and a record the Workers
 * stopped writing says since when. Re-check asks for a live answer.
 *
 * Its first line is the verdict (#12795): how many need fixing and how many
 * to watch, and since when. A shared visitor address's row says what the
 * card the landing page leaves out would have.
 *
 * A finding that began within 2 hours after an upgrade, a settings save or
 * a migration run says what changed (#12800).
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  // The server's answers, worded as every page words them.
  const actual: { getFriendlyMessage: (err: unknown) => string } =
    jest.requireActual<{
      default: { getFriendlyMessage: (err: unknown) => string };
    }>("../../../UI/Utils/API/API").default;

  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

/*
 * A self-hosted server, whatever config.env says: the suites run with
 * BILLING_ENABLED=true, OneUptime Cloud, where a failure names no command
 * to run - only a self-hosted server's admin runs npm run doctor.
 */
jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = { ...actualConfig };

  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mockedConfig;
});

import { FINDING_ROW_COPY } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingFold";
import InstallationHealthSummary, {
  INSTALLATION_HEALTH_API_ROUTE,
  INSTALLATION_HEALTH_COPY,
  INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL,
  InstallationHealthDoctorLine,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { UNCHECKED_COPY } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/UncheckedChecks";
import {
  FINDINGS_HISTORY_API_ROUTE,
  FINDINGS_HISTORY_COPY,
  formatHistoryDuration,
  formatHistoryMoment,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingsHistoryData";
import HealthIndex from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Index";
import { InstallationHealthFindingsState } from "../../../../App/FeatureSet/AdminDashboard/src/Utils/InstallationHealthFindings";
import {
  CHANGES_SHOWN_WITH_A_FINDING,
  INSTANCE_CHANGE_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstanceChangeWords";
import {
  VISITOR_ADDRESSES_API_ROUTE,
  VISITOR_ADDRESSES_COMPOSE_GUIDE,
  VISITOR_ADDRESSES_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/VisitorAddressesSummary";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_SECONDS,
  INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON,
  INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES,
  INSTALLATION_HEALTH_CLICKHOUSE_INSERTS_KEPT_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_SLOW_PING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
  INSTALLATION_HEALTH_UNCHECKED_FIX,
  INSTALLATION_HEALTH_UNCHECKED_WORDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthUncheckedReason,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  NOT_RECEIVING_TIMES,
  NOT_RECEIVING_WORDS,
  TELEMETRY_LOST_WORDS,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import {
  TELEMETRY_REFUSED_MORE_PROJECTS,
  VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
} from "../../../Types/InstallationHealth/TelemetryRefusals";
import {
  CLOCK_SKEW_BEHIND_WORDS,
  CLOCK_SKEW_SECONDS,
} from "../../../Types/InstallationHealth/ClockSkew";
import { PROBE_CLOCK_SKEW_AHEAD_WORDS } from "../../../Types/Probe/ProbeClockSkew";
import { INSTALLATION_HEALTH_SETUP_REASON_WORDS } from "../../../Types/InstallationHealth/InstallationHealthSetupReason";
import {
  INSTALLATION_HEALTH_BREAKING_CHANGES,
  INSTALLATION_HEALTH_UPDATE_WORDS,
  InstallationHealthUpdate,
} from "../../../Types/InstallationHealth/UpdateAvailableHealth";
import {
  DATASTORE_VERSION_TITLE,
  DATASTORE_VERSION_WORDS,
} from "../../../Types/InstallationHealth/DatastoreVersionHealth";
import { JSONObject } from "../../../Types/JSON";
import { ClickhouseInsertRefusalCode } from "../../../Types/AnalyticsDatabase/ClickhouseReplicationHealth";
import {
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_CHECKS,
  SERVER_SETUP_STATUS_WORDS,
  ServerInstallKind,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX,
  INSTALLATION_HEALTH_SCHEDULED_JOBS,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import {
  INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import { INSTALLATION_HEALTH_POSTGRES_WORDS } from "../../../Types/InstallationHealth/PostgresFindings";
import { INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES } from "../../../Types/InstallationHealth/PostgresDisk";
import { INSTALLATION_HEALTH_PGBOUNCER_SENTENCES } from "../../../Types/InstanceCapacity/PgBouncerPools";
import { INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES } from "../../../Types/InstallationHealth/DatastoreErrors";
import {
  INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS,
  INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS,
  INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_FIX,
  INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS,
} from "../../../Types/InstallationHealth/UpgradeHealth";
import {
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX,
  INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS,
} from "../../../Types/InstallationHealth/MigrationStepsHealth";
import {
  PROCESS_LOG_FIXES,
  PROCESS_MEMORY_FIXES,
  PROCESS_RESTARTING_WORDS,
  PROCESS_RESTART_TIMES,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../../Types/InstallationHealth/InstallKindWords";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { withPlainSpaces } from "../../../Types/NoBreakSpaces";
import {
  WORKSPACE_APP_PROBLEM_WORDS,
  WORKSPACE_APP_TITLES,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import {
  getUnexplainedServerErrorMessage,
  ERROR_REFERENCE_FIELD,
  UnexplainedErrorWords,
} from "../../../Types/Exception/UnexplainedError";
import { getOneUptimeHealthUrl } from "../../../UI/Utils/OneUptimeHealthLink";
import User from "../../../UI/Utils/User";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

type Locale = Record<string, unknown>;

function readLocale(locale: string): Locale {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Locale;
}

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      [locale]: { translation: readLocale(locale) },
    },
    interpolation: { escapeValue: false },
  });

  return instance;
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

const EARLIER: string = "2026-11-10T09:30:00.000Z";

function channel(
  name: ServerSendingChannel,
  state: ServerSendingState,
): {
  channel: ServerSendingChannel;
  state: ServerSendingState;
  hasWorked: boolean;
  lastWorkedAt: string | null;
  failingSince: string | null;
  lastFailure: string | null;
  setUpProblem: string | null;
} {
  return {
    channel: name,
    state: state,
    hasWorked: state === ServerSendingState.Working,
    lastWorkedAt: state === ServerSendingState.Working ? EARLIER : null,
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };
}

// A server with a lot wrong: Valkey down, a disk filling, no email, an update.
/*
 * The server setup checklist's answer: a server set up but for email, or
 * with email working too.
 */
function serverSetupOf(
  email: ServerSendingState,
): InstallationHealthFacts["serverSetup"] {
  return ServerSetupChecklistUtil.getAnswer({
    facts: {
      isHttpsSetUp: true,
      areSignupsClosed: true,
      email: channel(ServerSendingChannel.Email, email),
      sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
      call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
      emailSentThrough:
        email === ServerSendingState.Working ? "smtp.example.com" : null,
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
    },
    readerUserId: null,
  });
}

function busyFacts(): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: false,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [
      { name: "clickhouse default", freeInBytes: 15, totalInBytes: 100 },
    ],
    queues: [],
    version: {
      current: "14.0.100",
      latest: "14.0.108",
      isUpdateAvailable: true,
      isUpdateCheckDisabled: false,
    },
    serverSetup: ServerSetupChecklistUtil.getAnswer({
      facts: {
        isHttpsSetUp: true,
        areSignupsClosed: true,
        email: channel(ServerSendingChannel.Email, ServerSendingState.NotSetUp),
        sms: channel(ServerSendingChannel.SMS, ServerSendingState.Working),
        call: channel(ServerSendingChannel.Call, ServerSendingState.Working),
        emailSentThrough: null,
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
      },
      readerUserId: null,
    }),
  };
}

function answerOf(facts: InstallationHealthFacts): JSONObject {
  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: EARLIER,
  });

  return JSON.parse(JSON.stringify(answer)) as JSONObject;
}

// The verdict band's colour (#13559): fix, warn, all-right or unknown.
const toneOf: () => string | null = (): string | null => {
  return (
    screen
      .getByTestId("installation-health")
      .querySelector("[data-tone]")
      ?.getAttribute("data-tone") || null
  );
};

// Opens a finding's fold, where its fix and its guide are (#13560).
const openFold: (row: HTMLElement) => void = (row: HTMLElement): void => {
  const toggle: HTMLElement = within(row).getByTestId(
    "installation-health-finding-fold-toggle",
  );

  expect(toggle).toHaveAttribute("aria-expanded", "false");
  act(() => {
    toggle.click();
  });
  expect(toggle).toHaveAttribute("aria-expanded", "true");
};

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

// The route a call to the API asked, from /admin/health/ on.
function routeOf(call: Array<unknown>): string {
  const pathname: string = new globalThis.URL(
    String((call[0] as { url: URL }).url),
  ).pathname;

  return pathname.slice(pathname.indexOf("/admin/health/"));
}

// The calls that asked the doctor, and not the Workers' record.
function doctorCalls(): Array<Array<unknown>> {
  return mockGet.mock.calls.filter((call: Array<unknown>): boolean => {
    return routeOf(call) === INSTALLATION_HEALTH_API_ROUTE;
  });
}

const HOUR: number = 60 * 60 * 1000;

/*
 * A text as a reader reads it: without the isolates a sentence sets its
 * values in, and with the no-break space that holds a figure to its unit as
 * a space.
 */
function asRead(text: string): string {
  return withoutIsolateMarks(text).replace(/\u00a0/g, " ");
}

function readText(element: HTMLElement): string {
  return asRead(element.textContent || "");
}

function hoursAgo(hours: number): string {
  return new Date(Date.now() - hours * HOUR).toISOString();
}

// A period of the Workers' record, as GET /findings-history answers it.
function periodOf(data: {
  findingKey: string;
  level?: "fix" | "warn";
  openedAt: string;
  closedAt?: string | null;
  title?: string;
  words?: string;
}): JSONObject {
  const finding: JSONObject = {
    id: data.findingKey,
    level: data.level || "fix",
    title: data.title || "Background jobs",
    words: data.words || "Jobs are waiting.",
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: data.words || "Jobs are waiting.",
    fixSentence: null,
  };

  return {
    findingKey: data.findingKey,
    kind: data.findingKey,
    level: data.level || "fix",
    lastLevel: data.level || "fix",
    openedAt: data.openedAt,
    lastSeenAt: data.closedAt || hoursAgo(0),
    clearedAt: data.closedAt || null,
    closedAt: data.closedAt || null,
    checkCount: 4,
    finding: finding,
    worstFinding: finding,
  };
}

// A change to the server, as GET /findings-history answers it (#12800).
function changeOf(data: {
  id: string;
  kind: string;
  at: string;
  appVersion?: string;
  fromVersion?: string;
  fields?: Array<{ name: string; title: string }>;
  actorName?: string;
  credential?: string;
  migrations?: Array<string>;
}): JSONObject {
  return {
    id: data.id,
    kind: data.kind,
    at: data.at,
    appVersion: data.appVersion || "18.2.0",
    role: null,
    hostname: null,
    fromVersion: data.fromVersion || null,
    fields: data.fields || [],
    actorUserId: data.actorName ? "admin-1" : null,
    actorName: data.actorName || null,
    credential: data.credential || null,
    migrations: data.migrations || [],
    migrationCount: (data.migrations || []).length,
    summary: "",
  };
}

function historyOf(
  periods: Array<JSONObject>,
  data: {
    isRecording?: boolean;
    lastCheckAt?: string;
    changes?: Array<JSONObject>;
  } = {},
): JSONObject {
  return {
    from: hoursAgo(8 * 24),
    to: hoursAgo(0),
    timezone: "UTC",
    firstCheckAt: hoursAgo(40 * 24),
    lastCheckAt: data.lastCheckAt || hoursAgo(0),
    isRecording: data.isRecording ?? true,
    periods: periods,
    days: [],
    gaps: [],
    changes: data.changes || [],
  };
}

// The doctor answers `doctor`; the Workers' record answers `history`.
function respondWith(data: {
  doctor: JSONObject;
  history: JSONObject | HTTPErrorResponse;
}): void {
  mockGet.mockImplementation(async (call: unknown): Promise<unknown> => {
    if (routeOf([call]) === FINDINGS_HISTORY_API_ROUTE) {
      return data.history instanceof HTTPErrorResponse
        ? data.history
        : new HTTPResponse<JSONObject>(200, data.history, {});
    }

    return new HTTPResponse<JSONObject>(200, data.doctor, {});
  });
}

async function renderIn(
  locale: string,
  element: React.ReactElement = <InstallationHealthSummary />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

beforeEach(() => {
  mockGet.mockReset();
  // The reader: the Admin Dashboard's, a master admin of a self-hosted server.
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the card", () => {
  test("asks the doctor's route", async () => {
    respond(answerOf({ ...busyFacts(), isValkeyConnected: true }));

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      INSTALLATION_HEALTH_API_ROUTE,
    );
  });

  test("a healthy server says so in one line", async () => {
    respond({ findings: [], checked: [], version: {}, checkedAt: EARLIER });

    await renderIn("en");

    // The card is named for a screen reader; its band says the verdict (#13559).
    expect(
      screen.getByRole("region", { name: INSTALLATION_HEALTH_COPY.title }),
    ).toBe(screen.getByTestId("installation-health"));
    expect(toneOf()).toBe("all-right");
    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toHaveTextContent("Everything looks right.");
    expect(
      screen.getByRole("heading", {
        level: 2,
        name: "Everything looks right.",
      }),
    ).toBeVisible();
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
  });

  test("a healthy server that runs without Valkey says so too, and the tiles know that it has none", async () => {
    const told: Array<InstallationHealthFindingsState> = [];
    respond({
      findings: [],
      checked: ["postgres", "clickhouse"],
      unchecked: [],
      valkey: { configured: false, reachable: false },
      version: {},
      checkedAt: EARLIER,
    });

    await renderIn(
      "en",
      <InstallationHealthSummary
        onFindings={(state: InstallationHealthFindingsState): void => {
          told.push(state);
        }}
      />,
    );

    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toHaveTextContent("Everything looks right.");
    expect(told[told.length - 1]).toMatchObject({
      kind: "answer",
      isWithoutValkey: true,
    });
  });

  test("worst first, each with its words and its fix", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const rows: Array<HTMLElement> = screen.getAllByRole("listitem");

    expect(
      rows.map((row: HTMLElement): string | null => {
        return row.getAttribute("data-testid");
      }),
    ).toEqual([
      `installation-health-${InstallationHealthFindingId.Valkey}`,
      "installation-health-setup-email",
      `installation-health-${InstallationHealthFindingId.ClickhouseDisk}`,
      `installation-health-${InstallationHealthFindingId.UpdateAvailable}`,
    ]);
    expect(
      rows.map((row: HTMLElement): string | null => {
        return row.getAttribute("data-level");
      }),
    ).toEqual(["fix", "fix", "warn", "warn"]);
    // The title on a line of its own, then what is wrong, then the fix.
    expect(
      within(rows[0]!).getByTestId("installation-health-finding-title"),
    ).toHaveTextContent("Valkey");
    expect(
      within(rows[0]!).getByTestId("installation-health-finding-words"),
    ).toHaveTextContent(
      "Valkey does not answer, so nobody can sign in, and open pages no longer update by themselves. Checks, incidents and paging go on without it.",
    );
    expect(rows[0]).toHaveTextContent(
      "Check that Valkey is running, and read its log for the reason.",
    );
  });

  /*
   * #12759: a check that could not run is never read as all right. With
   * nothing found, the card says how many checks ran and how many could
   * not, and names them, a row for each reason.
   */
  test("nothing found while a check could not run: how many ran of how many, never everything looks right, and the check named with why", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        isValkeyConnected: true,
        clickhouseDisks: [],
        // The server's processes were read (#12763), so their check ran.
        processes: {
          checkedAt: EARLIER,
          installKind: ServerInstallKind.DockerCompose,
          running: [],
          ended: [],
          missingRoles: [],
        },
        version: {
          current: "14.0.108",
          latest: "14.0.108",
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: null,
        /*
         * Valkey did not list its connections: who works the queues is not
         * known. Its failed jobs (#12932), the scheduled jobs' runs
         * (#12929) and the global Runners were read, so their checks ran.
         */
        queues: [
          {
            name: "Worker",
            waiting: 0,
            workers: null,
            overdue: null,
            failures: {
              lastFifteenMinutes: 0,
              lastHour: 0,
              lastAt: null,
              job: null,
              reason: null,
            },
          },
        ],
        scheduledJobs: { notRunning: [], failing: [], skipped: [] },
        // No global Runner (#12963): read, so its check ran.
        globalRunners: {
          runners: [],
          silentBefore: "2026-01-01T00:00:00.000Z",
        },
        /*
         * Twilio's callbacks (#12940), listed only when both what was
         * refused and what waited were read: read, so their check ran.
         */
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
        ownChecks: { alertsLateSince: null, capacityLateSince: null },
      }),
    );

    await renderIn("en");

    const total: number = Object.values(InstallationHealthCheck).length;

    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      screen.getByTestId("installation-health-unchecked-summary"),
    ).toHaveTextContent(
      `Nothing wrong found in ${total - 1} of ${total} checks; 1 could not run.`,
    );
    // The verdict's headline, amber: something could not be checked (#13559).
    expect(screen.getByRole("heading", { level: 2 })).toContainElement(
      screen.getByTestId("installation-health-unchecked-summary"),
    );
    expect(toneOf()).toBe("warn");

    const rows: Array<HTMLElement> = screen.getAllByRole("listitem");

    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute(
      "data-testid",
      `installation-health-unchecked-${InstallationHealthCheck.QueueWorkers}`,
    );
    expect(
      within(rows[0]!).getByTestId("installation-health-unchecked-title"),
    ).toHaveTextContent("Queue workers");
    expect(
      within(rows[0]!).getByTestId("installation-health-unchecked-words"),
    ).toHaveTextContent(
      INSTALLATION_HEALTH_UNCHECKED_WORDS[
        InstallationHealthUncheckedReason.ConnectionsUnlisted
      ],
    );
  });

  test("a check whose own read failed is a finding worth a look, said once, not again in a row of its own", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        isValkeyConnected: true,
        clickhouseDisks: [],
        version: {
          current: "14.0.108",
          latest: "14.0.108",
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: null,
        queues: [{ name: "Worker", waiting: 0, workers: 1, overdue: 0 }],
        ownChecks: { alertsLateSince: null, capacityLateSince: null },
        unchecked: [
          {
            check: InstallationHealthCheck.ClickhouseDisk,
            reason: InstallationHealthUncheckedReason.Failed,
            error: "Timeout error.",
          },
        ],
      }),
    );

    await renderIn("en");

    const rows: Array<HTMLElement> = screen.getAllByRole("listitem");

    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveAttribute("data-level", "warn");
    expect(
      within(rows[0]!).getByTestId("installation-health-finding-title"),
    ).toHaveTextContent("ClickHouse disk");
    expect(
      within(rows[0]!).getByTestId("installation-health-finding-words"),
    ).toHaveTextContent("Could not be checked: Timeout error.");
    expect(rows[0]).toHaveTextContent(INSTALLATION_HEALTH_UNCHECKED_FIX.failed);
    // Counted with the findings, in the verdict's words since #12795.
    expect(
      screen.getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("1 to watch");
    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      screen.queryByTestId("installation-health-unchecked-summary"),
    ).toBeNull();
  });

  /*
   * #12760: a check whose read ran out of time says the seconds it had in
   * the reader's plural, as a finding's counts are, not as the server wrote
   * them in English.
   */
  test("a check that ran out of time says its seconds in the reader's plural", async () => {
    respond({
      findings: [],
      checked: [InstallationHealthCheck.Clickhouse],
      unchecked: [
        {
          check: InstallationHealthCheck.QueueWorkers,
          title: "Queue workers",
          words:
            INSTALLATION_HEALTH_UNCHECKED_WORDS[
              InstallationHealthUncheckedReason.TimedOut
            ],
          // Not what the card says: it says the count.
          values: { seconds: "1 seconds" },
          plurals: {
            seconds: { count: 1, ...INSTALLATION_HEALTH_SECONDS },
          },
          sentence: "Could not be checked: no answer within 1 seconds.",
        },
      ],
      version: {},
      checkedAt: EARLIER,
    });

    await renderIn("en");

    expect(
      screen.getByTestId(
        `installation-health-unchecked-${InstallationHealthCheck.QueueWorkers}`,
      ),
    ).toHaveTextContent("Could not be checked: no answer within 1 second.");
  });

  test("checks that could not run for one reason share a row, after the findings, naming each", async () => {
    const words: string =
      INSTALLATION_HEALTH_UNCHECKED_WORDS[
        InstallationHealthUncheckedReason.DatastoreDown
      ];
    const sentence: string =
      "Could not be checked, as PostgreSQL does not answer.";

    respond({
      findings: [
        {
          id: InstallationHealthFindingId.Postgres,
          level: "fix",
          title: "PostgreSQL",
          words:
            "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
        },
      ],
      checked: [InstallationHealthCheck.Clickhouse],
      unchecked: [
        {
          check: InstallationHealthCheck.Migrations,
          title: "Database migrations",
          words: words,
          values: { datastore: "PostgreSQL" },
          sentence: sentence,
        },
        {
          check: InstallationHealthCheck.Version,
          title: "Version",
          words: words,
          values: { datastore: "PostgreSQL" },
          sentence: sentence,
        },
      ],
      version: {},
      checkedAt: EARLIER,
    });

    await renderIn("en");

    const rows: Array<HTMLElement> = screen.getAllByRole("listitem");

    expect(
      rows.map((row: HTMLElement): string | null => {
        return row.getAttribute("data-testid");
      }),
    ).toEqual([
      `installation-health-${InstallationHealthFindingId.Postgres}`,
      `installation-health-unchecked-${InstallationHealthCheck.Migrations}`,
    ]);
    expect(
      within(rows[1]!).getByTestId("installation-health-unchecked-title"),
    ).toHaveTextContent("Database migrations, Version");
    expect(
      within(rows[1]!).getByTestId("installation-health-unchecked-words"),
    ).toHaveTextContent(sentence);
    // Something to fix: no count of checks in its place.
    expect(
      screen.queryByTestId("installation-health-unchecked-summary"),
    ).toBeNull();
  });

  /*
   * #12784: the heartbeat someone outside watches - when the last was sent,
   * to which host, and what it answered, never the URL; one the URL did not
   * take is something to look at too. A server that sends none says nothing
   * of it.
   */
  test("a server that sends a heartbeat says when the last went, to which host, and what it answered", async () => {
    respond({
      findings: [],
      checked: [],
      version: {},
      checkedAt: EARLIER,
      selfHeartbeat: {
        host: "oneuptime.com",
        lastAttempt: { at: EARLIER, statusCode: 200, error: null },
      },
    });

    await renderIn("en");

    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toHaveTextContent("Everything looks right.");
    expect(
      withoutIsolateMarks(
        screen.getByTestId("installation-health-heartbeat").textContent || "",
      ),
    ).toMatch(/^Heartbeat sent .+ to oneuptime\.com, which answered 200\.$/);
  });

  test("a heartbeat the URL did not take is something to look at", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        selfHeartbeat: {
          host: "oneuptime.com",
          lastAttempt: { at: EARLIER, statusCode: 404, error: null },
        },
      }),
    );

    await renderIn("en");

    const row: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.SelfHeartbeatNotTaken}`,
    );

    expect(row).toHaveAttribute("data-level", InstallationHealthLevel.Warn);
    expect(
      withoutIsolateMarks(
        within(row).getByTestId("installation-health-finding-words")
          .textContent || "",
      ),
    ).toMatch(
      /^The heartbeat URL answered 404 at .+, so whoever watches this server from outside does not hear from it\.$/,
    );
    expect(
      withoutIsolateMarks(
        screen.getByTestId("installation-health-heartbeat").textContent || "",
      ),
    ).toContain("which answered 404.");
  });

  test("a server that sends no heartbeat says nothing of one", async () => {
    respond({ findings: [], checked: [], version: {}, checkedAt: EARLIER });

    await renderIn("en");

    expect(screen.queryByTestId("installation-health-heartbeat")).toBe(null);
  });

  test("a word too long for the line breaks in the card, rather than run out of it", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    for (const row of screen.getAllByRole("listitem")) {
      const words: HTMLElement = within(row).getByTestId(
        "installation-health-finding-words",
      );

      expect(words.parentElement).toHaveClass("min-w-0");
      expect(words.parentElement).toHaveClass("break-words");
    }
  });

  test("the doctor's line names npm run doctor as a command, with a copy button", async () => {
    await renderIn("en", <InstallationHealthDoctorLine />);

    const description: HTMLElement = screen.getByTestId(
      "installation-health-description",
    );
    const command: HTMLElement = within(description).getByTestId(
      "error-where-to-look-command",
    );

    expect(command.querySelector("code")).toHaveTextContent("npm run doctor");
    expect(command.querySelector("code")).toHaveAttribute("dir", "ltr");
    expect(within(command).getByRole("button")).toHaveAccessibleName("Copy");
    // "5 minutes" is held on one line, as a page holds a figure to its unit.
    expect(readText(description)).toBe(INSTALLATION_HEALTH_COPY.description);
  });

  /*
   * #12793: a Kubernetes install has no npm run doctor; its check is
   * diagnose.sh. The standalone quickstart has neither: its doctor is a
   * service of compose.quickstart.yml (#13059). A server that cannot tell
   * names both, each with its install.
   */
  test.each([
    {
      installKind: ServerInstallKind.Kubernetes as const,
      commands: ["./diagnose.sh"],
    },
    {
      installKind: ServerInstallKind.DockerComposeQuickstart as const,
      commands: ["docker compose -f compose.quickstart.yml run --rm doctor"],
    },
    {
      installKind: ServerInstallKind.Unknown as const,
      commands: ["npm run doctor", "./diagnose.sh"],
    },
  ])(
    "on $installKind, its description names the check of that install",
    async ({
      installKind,
      commands,
    }: {
      installKind:
        | ServerInstallKind.Kubernetes
        | ServerInstallKind.DockerComposeQuickstart
        | ServerInstallKind.Unknown;
      commands: Array<string>;
    }) => {
      process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] = installKind;

      try {
        await renderIn("en", <InstallationHealthDoctorLine />);

        const description: HTMLElement = screen.getByTestId(
          "installation-health-description",
        );

        expect(
          within(description)
            .getAllByTestId("error-where-to-look-command")
            .map((command: HTMLElement): string => {
              return command.querySelector("code")?.textContent || "";
            }),
        ).toEqual(commands);
        /*
         * Drawn with "5 minutes" held on one line (NoBreakSpaces): the card
         * is served the answer the Workers check every 5 minutes (#12786).
         */
        expect(withPlainSpaces(description.textContent || "")).toBe(
          INSTALLATION_HEALTH_DESCRIPTION_ON_INSTALL[installKind],
        );
      } finally {
        delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
      }
    },
  );

  test("on Docker Compose, its description is as it was", async () => {
    process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] =
      ServerInstallKind.DockerCompose;

    try {
      await renderIn("en", <InstallationHealthDoctorLine />);

      // "5 minutes" held on one line, as above.
      expect(
        withPlainSpaces(
          screen.getByTestId("installation-health-description").textContent ||
            "",
        ),
      ).toBe(INSTALLATION_HEALTH_COPY.description);
    } finally {
      delete process.env[SERVER_INSTALL_KIND_ENVIRONMENT_KEY];
    }
  });

  test("a step of the server setup checklist, in its own words, sends the admin to Server setup", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const email: HTMLElement = screen.getByTestId(
      "installation-health-setup-email",
    );

    expect(email).toHaveTextContent(
      String(SERVER_SETUP_STATUS_WORDS.email["not-set-up"]),
    );
    // Its fix, the way to Server setup, is in the fold (#13560).
    openFold(email);
    expect(
      within(email).getByRole("link", { name: INSTALLATION_HEALTH_SETUP_FIX }),
    ).toHaveAttribute("href", "/admin/setup");
  });

  test("a finding is one sentence until How to fix opens the rest, and nothing it says is lost (#13560)", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const row: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.ClickhouseDisk}`,
    );
    const fold: HTMLElement = within(row).getByTestId(
      "installation-health-finding-fold",
    );
    const toggle: HTMLElement = within(row).getByRole("button", {
      name: FINDING_ROW_COPY.howToFix,
    });

    // What is wrong, in one sentence; the rest folded, and still drawn.
    expect(
      within(row).getByTestId("installation-health-finding-words"),
    ).toBeVisible();
    expect(fold).not.toBeVisible();
    expect(fold.textContent).not.toBe("");

    // A button that says which way it is, and which part it opens.
    expect(toggle).toHaveAttribute("type", "button");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveAttribute("aria-controls", fold.id);
    expect(toggle).toHaveAccessibleDescription("ClickHouse disk");

    act(() => {
      toggle.click();
    });

    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(fold).toBeVisible();
    expect(
      within(fold).getByRole("link", {
        name: INSTALLATION_HEALTH_COPY.readTheGuide,
      }),
    ).toBeVisible();

    act(() => {
      toggle.click();
    });

    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(fold).not.toBeVisible();
  });

  test("what is only worth knowing is apart, after what needs attention, under its own heading (#13560)", async () => {
    const answer: JSONObject = answerOf(busyFacts());

    // Worth knowing, beside the busy server's problems.
    (answer["findings"] as Array<JSONObject>).push(
      JSON.parse(
        JSON.stringify(
          InstallationHealthUtil.finding({
            id: InstallationHealthFindingId.DatastoreVersionUntested,
            level: InstallationHealthLevel.Info,
            title: "PostgreSQL version",
            words: "PostgreSQL 19 is newer than any OneUptime is tested on.",
            fix: "Nothing to do until OneUptime is tested on it.",
          }),
        ),
      ) as JSONObject,
    );
    respond(answer);

    await renderIn("en");

    const card: HTMLElement = screen.getByTestId("installation-health");
    const worthKnowing: HTMLElement = within(card).getByTestId(
      "installation-health-worth-knowing",
    );
    const infoRows: Array<HTMLElement> = Array.from(
      card.querySelectorAll<HTMLElement>(
        `li[data-level="${InstallationHealthLevel.Info}"]`,
      ),
    );
    const problems: Array<HTMLElement> = Array.from(
      card.querySelectorAll<HTMLElement>(
        `li[data-level="${InstallationHealthLevel.Fix}"], li[data-level="${InstallationHealthLevel.Warn}"]`,
      ),
    );

    expect(
      within(worthKnowing).getByRole("heading", {
        level: 3,
        name: INSTALLATION_HEALTH_COPY.worthKnowing,
      }),
    ).toBeVisible();
    expect(infoRows.length).toBeGreaterThan(0);
    expect(problems.length).toBeGreaterThan(0);

    for (const row of infoRows) {
      expect(worthKnowing).toContainElement(row);
      // Nothing to fix: its fold says what to do.
      expect(
        within(row).getByTestId("installation-health-finding-fold-toggle"),
      ).toHaveTextContent(FINDING_ROW_COPY.whatToDo);
    }

    for (const row of problems) {
      expect(worthKnowing).not.toContainElement(row);
      expect(
        row.compareDocumentPosition(worthKnowing) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }
  });

  test("a finding with a page of its own links it; one with a guide opens it in a new tab", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    expect(
      within(
        screen.getByTestId(
          `installation-health-${InstallationHealthFindingId.ClickhouseDisk}`,
        ),
      ).getByRole("link", { name: "ClickHouse disk" }),
    ).toHaveAttribute("href", "/admin/health/clickhouse");

    const update: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.UpdateAvailable}`,
    );

    // The guide is in the fold, with the fix (#13560).
    openFold(update);

    const guide: HTMLElement = within(update).getByRole("link", {
      name: "Read the guide",
    });

    expect(guide).toHaveAttribute("href", "/docs/installation/upgrading");
    expect(guide).toHaveAttribute("target", "_blank");
  });

  test("a project's custom domain is not on the card, whatever its certificate says, and HOST's is (#13012)", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        tlsCertificateIssues: [
          ...[1, 2].map((index: number) => {
            return {
              domain: `status${index}.acme.com`,
              status: "expiring_soon" as const,
              daysUntilExpiry: 10,
              recentOrderFailures: 3,
              lastOrderError: `We could not renew the certificate of status${index}.acme.com because its CNAME record could not be verified.`,
              isPrimaryHost: false,
              lastOrderCause: "cname-removed",
            };
          }),
          {
            domain: "oneuptime.example.com",
            status: "expired" as const,
            daysUntilExpiry: 0,
            recentOrderFailures: 3,
            isPrimaryHost: true,
          },
        ],
      }),
    );

    await renderIn("en");

    expect(
      screen.getByTestId(
        `installation-health-${InstallationHealthFindingId.TlsCertificateExpiry}-oneuptime.example.com`,
      ),
    ).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent("status1.acme.com");
    expect(document.body).not.toHaveTextContent("status2.acme.com");
  });

  /*
   * #12765: ClickHouse refused the logs' inserts - a read-only table - and
   * still answered a ping, so the card said "Everything looks right." The
   * refusal the writers kept is on the card at the next check.
   */
  test("an insert ClickHouse refused is on the card at the next check, which table and why", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        clickhouseHealth: {
          insertRefusals: [
            {
              table: "LogItemV3",
              code: ClickhouseInsertRefusalCode.TableIsReadOnly,
              at: EARLIER,
            },
          ],
        },
      }),
    );

    await renderIn("en");

    const row: HTMLElement = screen.getByTestId(
      "installation-health-clickhouse-inserts-refused-242",
    );

    expect(row).toHaveAttribute("data-level", "fix");
    expect(withoutIsolateMarks(row.textContent || "")).toContain(
      "ClickHouse refused inserts into Log: TABLE_IS_READ_ONLY, most recently at",
    );
    expect(
      within(row).getByRole("link", { name: "ClickHouse refused inserts" }),
    ).toHaveAttribute("href", "/admin/health/clickhouse");
  });

  /*
   * A read the server could not explain says what failed, why, the
   * reference of its log lines with a copy button, and where to look - the
   * doctor's command - but no link to OneUptime Health, which is the page
   * the reader is on. Try again reads it again, in place.
   */
  test("a read the server could not explain says what failed, its reference and where to look, and Try again reads it again", async () => {
    const reference: string = "9c4e1a07";

    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        {
          message: getUnexplainedServerErrorMessage(reference),
          [ERROR_REFERENCE_FIELD]: reference,
        },
        {},
      ),
    );

    await renderIn("en");

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(toneOf()).toBe("unknown");
    expect(
      within(card).getByRole("heading", {
        level: 2,
        name: INSTALLATION_HEALTH_COPY.loadFailed,
      }),
    ).toBe(
      within(card).getByTestId("installation-health-load-failed").parentElement,
    );
    // The headline says what failed: the explanation does not say it again.
    expect(within(card).queryByTestId("error-what-failed")).toBeNull();
    expect(within(card).getByTestId("error-reference")).toHaveTextContent(
      reference,
    );
    expect(
      within(card).getByTestId("error-where-to-look-command"),
    ).toHaveTextContent("npm run doctor -- --logs");

    // On OneUptime Health itself, nothing sends the reader to it.
    window.history.pushState(
      {},
      "",
      new globalThis.URL(getOneUptimeHealthUrl().toString()).pathname,
    );

    try {
      cleanup();
      mockGet.mockResolvedValueOnce(
        new HTTPErrorResponse(
          500,
          {
            message: getUnexplainedServerErrorMessage(reference),
            [ERROR_REFERENCE_FIELD]: reference,
          },
          {},
        ),
      );
      await renderIn("en");

      expect(screen.queryByTestId("error-open-health")).toBeNull();
      expect(screen.getByTestId("installation-health")).not.toHaveTextContent(
        UnexplainedErrorWords.openHealth,
      );

      respond(answerOf(busyFacts()));

      await act(async () => {
        screen.getByTestId("refresh-button").click();
      });
      await flush();

      expect(screen.getAllByRole("listitem").length).toBe(4);
      expect(doctorCalls()).toHaveLength(3);
    } finally {
      window.history.pushState({}, "", "/");
    }
  });

  test("a gateway's 502 says the server did not answer, with no reference", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(502, { message: "Bad Gateway" }, {}),
    );

    await renderIn("en");

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(card).toHaveTextContent(INSTALLATION_HEALTH_COPY.loadFailed);
    expect(card).toHaveTextContent(UnexplainedErrorWords.serverDownWhy);
    expect(within(card).queryByTestId("error-reference")).toBeNull();
    expect(
      within(card).getByTestId("error-where-to-look-command"),
    ).toHaveTextContent("npm run doctor");
  });

  test("a refusal the server worded is said as it is", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(
        422,
        { message: "Only master admins can see this." },
        {},
      ),
    );

    await renderIn("en");

    expect(screen.getByTestId("installation-health")).toHaveTextContent(
      "Only master admins can see this.",
    );
  });

  test("an answer that is not one says so too, in the headline alone, with Try again", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderIn("en");

    const card: HTMLElement = screen.getByTestId("installation-health");

    expect(
      within(card).getByTestId("installation-health-load-failed"),
    ).toHaveTextContent(INSTALLATION_HEALTH_COPY.loadFailed);
    /*
     * Not said twice: loadError's first sentence is the headline, and Try
     * again does what its second asks.
     */
    expect(card).not.toHaveTextContent(INSTALLATION_HEALTH_COPY.loadError);
    expect(
      within(card).getByRole("button", {
        name: INSTALLATION_HEALTH_COPY.tryAgain,
      }),
    ).toBe(within(card).getByTestId("refresh-button"));
  });

  test("renders a card-shaped skeleton while loading with Re-check disabled", async () => {
    let resolveLoad!: (value: unknown) => void;
    mockGet.mockImplementationOnce((): Promise<unknown> => {
      return new Promise<unknown>((resolve: (value: unknown) => void) => {
        resolveLoad = resolve;
      });
    });

    const instance: i18n = await instanceFor("en");

    render(
      <I18nextProvider i18n={instance}>
        <MemoryRouter>
          <InstallationHealthSummary />
        </MemoryRouter>
      </I18nextProvider>,
    );

    expect(screen.getByTestId("installation-health")).toBeVisible();
    expect(toneOf()).toBe("unknown");
    expect(screen.queryByRole("heading", { level: 2 })).toBeNull();
    const skeleton: HTMLElement = screen.getByTestId(
      "installation-health-skeleton",
    );
    expect(skeleton).toBeVisible();
    expect(within(skeleton).getByRole("status")).toBeVisible();

    const recheckBtn: HTMLElement = screen.getByRole("button", {
      name: INSTALLATION_HEALTH_COPY.recheck,
    });
    expect(recheckBtn).toBeDisabled();

    resolveLoad(
      new HTTPResponse<JSONObject>(
        200,
        { findings: [], checked: [], version: {}, checkedAt: EARLIER },
        {},
      ),
    );
    await flush();

    expect(screen.queryByTestId("installation-health-skeleton")).toBeNull();
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
    expect(recheckBtn).not.toBeDisabled();
  });

  test("its first line is the verdict, with when it was checked, and Re-check reloads in place", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    // busyFacts produces 2 Fix (Valkey, setup-email) and 2 Warn (ClickHouse disk, UpdateAvailable).
    const verdict: HTMLElement = screen.getByTestId(
      "installation-health-verdict",
    );

    expect(verdict).toHaveAttribute("data-level", "fix");
    expect(verdict).toHaveAttribute("data-tone", "fix");
    expect(within(verdict).getByRole("heading", { level: 2 })).toContainElement(
      within(verdict).getByTestId("installation-health-fix-count"),
    );
    expect(
      within(verdict).getByTestId("installation-health-fix-count"),
    ).toHaveTextContent("2 need fixing");
    expect(
      within(verdict).getByTestId("installation-health-fix-count"),
    ).toHaveClass("text-red-700");
    expect(
      within(verdict).getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("2 to watch");
    /*
     * A screen reader says the counts apart, without the mark between them:
     * never "2 need fixing2 to watch".
     */
    expect(
      within(verdict).getByRole("heading", { level: 2 }),
    ).toHaveAccessibleName("2 need fixing 2 to watch");
    // Nothing comes before it in the card.
    expect(
      screen.getByTestId("installation-health").querySelector("[data-testid]"),
    ).toBe(verdict);
    // When it was checked, and Re-check, at the band's end.
    expect(
      within(verdict).getByTestId("installation-health-checked-at"),
    ).toHaveTextContent(/Checked /);
    expect(
      within(verdict).getByRole("button", {
        name: INSTALLATION_HEALTH_COPY.recheck,
      }),
    ).toBeVisible();
    // The card has no description: the doctor's line is at the page's foot.
    expect(screen.queryByTestId("installation-health-description")).toBeNull();

    // Clicking Re-check re-fetches /admin/health/doctor in place and updates findings.
    respond({ findings: [], checked: [], version: {}, checkedAt: EARLIER });

    await act(async () => {
      screen
        .getByRole("button", { name: INSTALLATION_HEALTH_COPY.recheck })
        .click();
    });
    await flush();

    expect(doctorCalls()).toHaveLength(2);
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
    expect(screen.queryByTestId("installation-health-verdict")).toBeNull();
    expect(screen.queryByTestId("installation-health-fix-count")).toBeNull();
    expect(screen.queryByTestId("installation-health-warn-count")).toBeNull();
  });

  /*
   * The parts' tiles take what it found, and the Enterprise figures read
   * again with each check (#13561): which one answered is told with it.
   */
  test("tells the page what it found and which check answered: the first, then a Re-check's when its answer comes", async () => {
    const told: Array<InstallationHealthFindingsState> = [];
    let answerRecheck: (response: unknown) => void = (): void => {};

    mockGet.mockImplementation(async (call: unknown): Promise<unknown> => {
      if (
        routeOf([call]) === INSTALLATION_HEALTH_API_ROUTE &&
        doctorCalls().length > 1
      ) {
        return new Promise((resolve: (response: unknown) => void): void => {
          answerRecheck = resolve;
        });
      }

      return new HTTPResponse<JSONObject>(200, answerOf(busyFacts()), {});
    });

    await renderIn(
      "en",
      <InstallationHealthSummary
        onFindings={(state: InstallationHealthFindingsState): void => {
          told.push(state);
        }}
      />,
    );

    expect(told[told.length - 1]).toMatchObject({ kind: "answer", check: 0 });

    const toldBeforeRecheck: number = told.length;

    await act(async () => {
      screen
        .getByRole("button", { name: INSTALLATION_HEALTH_COPY.recheck })
        .click();
    });
    await flush();

    // The answer it replaces stays until the Re-check's comes: nothing is told.
    expect(doctorCalls()).toHaveLength(2);
    expect(told).toHaveLength(toldBeforeRecheck);

    await act(async () => {
      answerRecheck(
        new HTTPResponse<JSONObject>(
          200,
          { findings: [], checked: [], version: {}, checkedAt: EARLIER },
          {},
        ),
      );
    });
    await flush();

    expect(told[told.length - 1]).toEqual({
      kind: "answer",
      findings: [],
      unchecked: [],
      check: 1,
    });
  });

  /*
   * #12885: a newer release with nothing to read before taking it is worth
   * knowing, never a warning; one whose releases in between list breaking
   * changes names each of them.
   */
  const versionAnswer: (update: InstallationHealthUpdate) => JSONObject = (
    update: InstallationHealthUpdate,
  ): JSONObject => {
    return JSON.parse(
      JSON.stringify({
        findings: InstallationHealthUtil.versionFindings({
          ...busyFacts(),
          version: {
            current: "18.0.0",
            latest: "18.4.0",
            isUpdateAvailable: true,
            isUpdateCheckDisabled: false,
          },
          update: update,
        }),
        checked: [],
        version: {},
        checkedAt: EARLIER,
      }),
    ) as JSONObject;
  };

  test("a newer release with no breaking change is a note under the all-right line, never counted", async () => {
    respond(
      versionAnswer({
        breakingChanges: [],
        breakingChangeCount: 0,
        areBreakingChangesKnown: true,
        isSecurityUpdate: false,
        newerSince: EARLIER,
        daysBehind: 2,
      }),
    );

    await renderIn("en");

    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toHaveTextContent("Everything looks right.");

    const row: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.UpdateAvailable}`,
    );

    expect(row.getAttribute("data-level")).toBe(InstallationHealthLevel.Info);
    expect(row).toHaveTextContent(
      "This server runs OneUptime 18.0.0. 18.4.0 is out, and no release in between lists a breaking change.",
    );
    expect(screen.queryByTestId("installation-health-fix-count")).toBeNull();
    expect(screen.queryByTestId("installation-health-warn-count")).toBeNull();
  });

  test("breaking changes in between are a warning, with each one under its words as the notes put it", async () => {
    respond(
      versionAnswer({
        breakingChanges: [
          {
            version: "18.4.0",
            breakingChanges: [
              "Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
            ],
          },
          {
            version: "18.1.0",
            breakingChanges: ["Helm: <b>The chart</b> needs Helm 3.14"],
          },
        ],
        breakingChangeCount: 2,
        areBreakingChangesKnown: true,
        isSecurityUpdate: false,
        newerSince: EARLIER,
        daysBehind: 2,
      }),
    );

    await renderIn("en");

    expect(screen.queryByTestId("installation-health-all-right")).toBeNull();
    expect(
      screen.getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("1 to watch");

    const row: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.UpdateAvailable}`,
    );

    expect(row.getAttribute("data-level")).toBe(InstallationHealthLevel.Warn);
    expect(
      within(row).getByTestId("installation-health-finding-words"),
    ).toHaveTextContent(
      "This server runs OneUptime 18.0.0. 18.4.0 is out, with 2 breaking changes in between. Read them before you update.",
    );

    // The notes' lines are in the fold, with the fix (#13560).
    openFold(row);

    const details: HTMLElement = within(row).getByTestId(
      "installation-health-finding-details",
    );

    expect(
      within(details)
        .getAllByRole("listitem")
        .map((item: HTMLElement): string => {
          return item.textContent || "";
        }),
    ).toEqual([
      "18.4.0: Retention: A self-hosted server deletes notification logs after 30 days (48cce9c)",
      "18.1.0: Helm: <b>The chart</b> needs Helm 3.14",
    ]);
    // Text, never markup.
    expect(details.querySelector("b")).toBeNull();
  });

  test("with only warnings, the verdict says how many to watch, in amber", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        isValkeyConnected: true,
        serverSetup: serverSetupOf(ServerSendingState.Working),
      }),
    );

    await renderIn("en");

    const verdict: HTMLElement = screen.getByTestId(
      "installation-health-verdict",
    );

    expect(verdict).toHaveAttribute("data-level", "warn");
    expect(
      within(verdict).queryByTestId("installation-health-fix-count"),
    ).toBeNull();
    expect(
      within(verdict).getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("2 to watch");
  });

  test("one to fix reads in the singular", async () => {
    respond(
      answerOf({
        ...busyFacts(),
        clickhouseDisks: [
          { name: "clickhouse default", freeInBytes: 60, totalInBytes: 100 },
        ],
        version: {
          current: "14.0.108",
          latest: "14.0.108",
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: serverSetupOf(ServerSendingState.Working),
      }),
    );

    await renderIn("en");

    expect(
      screen.getByTestId("installation-health-fix-count"),
    ).toHaveTextContent("1 needs fixing");
    expect(screen.queryByTestId("installation-health-warn-count")).toBeNull();
  });

  test("it opens the OneUptime Health page, above everything else", async () => {
    mockGet.mockImplementation(async (data: unknown): Promise<unknown> => {
      const url: string = String((data as { url: URL }).url);

      if (url.endsWith(INSTALLATION_HEALTH_API_ROUTE)) {
        return new HTTPResponse<JSONObject>(200, answerOf(busyFacts()), {});
      }

      return new HTTPErrorResponse(404, {}, {});
    });

    await renderIn("en", <HealthIndex />);

    const card: HTMLElement = screen.getByTestId("installation-health");
    // On the Community Edition, the page's last line.
    const note: HTMLElement = screen.getByTestId("enterprise-health-note");

    expect(card).toBeVisible();
    expect(
      card.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // The side menu is the way to the other pages: no grid of them here.
    expect(screen.queryByText("Available on every edition")).toBeNull();
  });

  test("a shared visitor address's row says where people sign in from and what to set, once", async () => {
    const answer: JSONObject = answerOf({
      ...busyFacts(),
      sharedVisitorAddresses: [{ address: "10.0.0.5", people: 4 }],
    });

    mockGet.mockImplementation(async (data: unknown): Promise<unknown> => {
      const route: string = routeOf([data]);

      if (route === INSTALLATION_HEALTH_API_ROUTE) {
        return new HTTPResponse<JSONObject>(200, answer, {});
      }

      if (route === VISITOR_ADDRESSES_API_ROUTE) {
        return new HTTPResponse<JSONObject>(
          200,
          {
            checked: true,
            addresses: [{ address: "10.0.0.5", people: 4 }],
            addressCount: 1,
          },
          {},
        );
      }

      return new HTTPErrorResponse(404, {}, {});
    });

    await renderIn("en", <HealthIndex />);
    await flush();

    const row: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.SharedVisitorAddresses}`,
    );
    // The addresses and what to set are in the fold, the row's fix (#13560).
    openFold(row);

    // Read once the row is there.
    const inRow: HTMLElement = await within(row).findByTestId(
      "visitor-addresses-in-finding",
    );

    expect(
      within(inRow).getByTestId("visitor-addresses-list"),
    ).toHaveTextContent("10.0.0.5");
    expect(
      within(inRow).getByRole("link", {
        name: VISITOR_ADDRESSES_COPY.composeGuide,
      }),
    ).toHaveAttribute("href", VISITOR_ADDRESSES_COMPOSE_GUIDE);
    // Said once: no card says the same on the page (#13558).
    expect(screen.getAllByTestId("visitor-addresses")).toHaveLength(1);
  });
});

describe("the card, with the Workers' record (#12786)", () => {
  test("loading it serves the answer the Workers kept; Re-check asks for a live one", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    expect(String((doctorCalls()[0]![0] as { url: URL }).url)).not.toContain(
      "live=",
    );

    await act(async () => {
      screen
        .getByRole("button", { name: INSTALLATION_HEALTH_COPY.recheck })
        .click();
    });
    await flush();

    expect(String((doctorCalls()[1]![0] as { url: URL }).url)).toContain(
      "live=true",
    );
  });

  test("asks the record for today and the 7 days before it, in the reader's zone", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const call: Array<unknown> | undefined = mockGet.mock.calls.find(
      (candidate: Array<unknown>): boolean => {
        return routeOf(candidate) === FINDINGS_HISTORY_API_ROUTE;
      },
    );
    const url: globalThis.URL = new globalThis.URL(
      String((call![0] as { url: URL }).url),
    );

    expect(url.searchParams.get("days")).toBe("8");
    expect(url.searchParams.get("timezone")).toBeTruthy();
  });

  test("the verdict says since when something has needed attention, in its two largest units (#13559)", async () => {
    // 20 days and half a minute ago: said as 20 days, never "20 days 30 secs".
    const openedAt: string = hoursAgo(20 * 24 + 0.5 / 60);

    respondWith({
      doctor: answerOf(busyFacts()),
      history: historyOf([
        periodOf({ findingKey: InstallationHealthFindingId.Valkey, openedAt }),
      ]),
    });

    await renderIn("en");

    const since: HTMLElement = within(
      screen.getByTestId("installation-health-verdict"),
    ).getByTestId("installation-health-verdict-since");

    expect(readText(since)).toBe(
      asRead(`Since ${formatHistoryMoment(openedAt)} (20\u00A0days)`),
    );
  });

  test("each finding says since when it has been there, and how often it was there before", async () => {
    const openedAt: string = hoursAgo(2 + 40 / 60);

    respondWith({
      doctor: answerOf(busyFacts()),
      history: historyOf([
        periodOf({ findingKey: InstallationHealthFindingId.Valkey, openedAt }),
        ...[1, 2, 3, 4].map((day: number): JSONObject => {
          return periodOf({
            findingKey: InstallationHealthFindingId.Valkey,
            openedAt: hoursAgo(day * 24 + 1),
            closedAt: hoursAgo(day * 24),
          });
        }),
        // Longer ago than 7 days: not counted.
        periodOf({
          findingKey: InstallationHealthFindingId.Valkey,
          openedAt: hoursAgo(8 * 24 + 1),
          closedAt: hoursAgo(7 * 24 + 23),
        }),
      ]),
    });

    await renderIn("en");

    const valkey: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.Valkey}`,
    );
    const since: HTMLElement = within(valkey).getByTestId(
      "installation-health-finding-since",
    );

    expect(readText(since)).toContain(
      asRead(
        `Since ${formatHistoryMoment(openedAt)} (${formatHistoryDuration(
          (2 * 60 + 40) * 60,
        )})`,
      ),
    );
    expect(
      within(valkey).getByTestId("installation-health-finding-also-seen"),
    ).toHaveTextContent("Also seen 4 times in the last 7 days");

    /*
     * How long it has lasted, at the row's end, and since when on hover:
     * the sentence above is in the fold (#13560).
     */
    const lasted: HTMLElement = within(valkey).getByTestId(
      "installation-health-finding-lasted",
    );

    expect(readText(lasted)).toBe(
      asRead(formatHistoryDuration((2 * 60 + 40) * 60)),
    );
    expect(asRead(lasted.getAttribute("title") || "")).toBe(
      asRead(
        `Since ${formatHistoryMoment(openedAt)} (${formatHistoryDuration(
          (2 * 60 + 40) * 60,
        )})`,
      ),
    );
    expect(lasted).toBeVisible();
    expect(since).not.toBeVisible();

    // A finding the record has no open period for says nothing of when.
    expect(
      within(
        screen.getByTestId(
          `installation-health-${InstallationHealthFindingId.ClickhouseDisk}`,
        ),
      ).queryByTestId("installation-health-finding-since"),
    ).toBeNull();
  });

  test("a Fix that came and went overnight is listed in the morning, with its start and its end", async () => {
    const openedAt: string = hoursAgo(7);
    const closedAt: string = hoursAgo(7 - 20 / 60);

    respondWith({
      doctor: { findings: [], checked: [], version: {}, checkedAt: EARLIER },
      history: historyOf([
        periodOf({
          findingKey: InstallationHealthFindingId.QueueBacklog,
          openedAt,
          closedAt,
        }),
        // Cleared longer ago than a day: not listed.
        periodOf({
          findingKey: InstallationHealthFindingId.ClickhouseDisk,
          openedAt: hoursAgo(30),
          closedAt: hoursAgo(29),
          title: "ClickHouse disk",
        }),
      ]),
    });

    await renderIn("en");

    // Nothing needs attention now...
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();

    // ...and what did overnight is listed, with when.
    const cleared: HTMLElement = screen.getByTestId(
      "installation-health-cleared",
    );

    expect(cleared).toHaveTextContent(FINDINGS_HISTORY_COPY.clearedRecently);

    const rows: Array<HTMLElement> = within(cleared).getAllByTestId(
      "installation-health-cleared-period",
    );

    expect(rows).toHaveLength(1);
    expect(rows[0]).toHaveTextContent("Background jobs");
    expect(readText(within(rows[0]!).getByTestId("history-period-when"))).toBe(
      asRead(
        `Needed fixing from ${formatHistoryMoment(openedAt)} to ${formatHistoryMoment(
          closedAt,
        )} (${formatHistoryDuration(20 * 60)}).`,
      ),
    );

    /*
     * One line, which names what cleared and opens their list (#13560): it
     * says which way it is.
     */
    const toggle: HTMLElement = within(cleared).getByTestId(
      "installation-health-cleared-toggle",
    );

    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(
      within(cleared).getByTestId("installation-health-cleared-names"),
    ).toHaveTextContent("Background jobs");
    expect(rows[0]).not.toBeVisible();

    act(() => {
      toggle.click();
    });

    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(rows[0]).toBeVisible();
  });

  test(`a finding that began within 2 hours after a change to the server says what changed, newest first, ${CHANGES_SHOWN_WITH_A_FINDING} at most (#12800)`, async () => {
    const openedAt: number = Date.now() - 2 * HOUR;
    const before: (minutes: number) => string = (minutes: number): string => {
      return new Date(openedAt - minutes * 60 * 1000).toISOString();
    };

    respondWith({
      doctor: answerOf(busyFacts()),
      history: historyOf(
        [
          periodOf({
            findingKey: InstallationHealthFindingId.Valkey,
            openedAt: new Date(openedAt).toISOString(),
          }),
        ],
        {
          changes: [
            // After it began, and a process that started: not said.
            changeOf({
              id: "later",
              kind: "version-changed",
              at: new Date(openedAt + 10 * 60 * 1000).toISOString(),
              fromVersion: "18.2.0",
              appVersion: "18.2.1",
            }),
            changeOf({ id: "started", kind: "process-started", at: before(5) }),
            changeOf({
              id: "upgraded",
              kind: "version-changed",
              at: before(30),
              fromVersion: "18.1.0",
            }),
            changeOf({
              id: "migrated",
              kind: "migrations-ran",
              at: before(35),
              migrations: [
                "AddA1809210010000",
                "AddB1809210020000",
                "AddC1809210030000",
                "AddD1809210040000",
              ],
            }),
            changeOf({
              id: "saved-with-key",
              kind: "settings-changed",
              at: before(40),
              fields: [
                { name: "smtpHost", title: "SMTP Host" },
                { name: "smtpPort", title: "SMTP Port" },
              ],
              actorName: "Ada Admin",
              credential: "Master API Key",
            }),
            changeOf({
              id: "saved",
              kind: "settings-changed",
              at: before(90),
              fields: [{ name: "disableSignup", title: "Disable Signup" }],
            }),
          ],
        },
      ),
    });

    await renderIn("en");

    const valkey: HTMLElement = screen.getByTestId(
      `installation-health-${InstallationHealthFindingId.Valkey}`,
    );
    const changed: HTMLElement = within(valkey).getByTestId(
      "changed-shortly-before",
    );

    expect(readText(changed)).toContain(
      INSTANCE_CHANGE_COPY.changedShortlyBefore,
    );
    expect(
      within(changed)
        .getAllByTestId("changed-shortly-before-change")
        .map((item: HTMLElement): string => {
          return readText(item);
        }),
    ).toEqual([
      asRead(
        `${formatHistoryMoment(before(30))}: Version changed from 18.1.0 to 18.2.0.`,
      ),
      asRead(
        `${formatHistoryMoment(before(35))}: 4 schema migrations ran: AddA1809210010000, AddB1809210020000, AddC1809210030000, \u2026.`,
      ),
      asRead(
        `${formatHistoryMoment(before(40))}: Ada Admin changed server settings through the Master API Key: SMTP Host, SMTP Port.`,
      ),
    ]);
    expect(readText(changed)).toContain("And 1 more change.");

    // A finding that began with nothing changed before it says nothing of it.
    expect(
      within(
        screen.getByTestId(
          `installation-health-${InstallationHealthFindingId.ClickhouseDisk}`,
        ),
      ).queryByTestId("changed-shortly-before"),
    ).toBeNull();
  });

  test("so does one that came and went overnight (#12800)", async () => {
    const upgradedAt: string = hoursAgo(7.5);

    respondWith({
      doctor: { findings: [], checked: [], version: {}, checkedAt: EARLIER },
      history: historyOf(
        [
          periodOf({
            findingKey: InstallationHealthFindingId.QueueBacklog,
            openedAt: hoursAgo(7),
            closedAt: hoursAgo(6.5),
          }),
        ],
        {
          changes: [
            changeOf({
              id: "upgraded",
              kind: "version-changed",
              at: upgradedAt,
              fromVersion: "18.1.0",
            }),
          ],
        },
      ),
    });

    await renderIn("en");

    const row: HTMLElement = within(
      screen.getByTestId("installation-health-cleared"),
    ).getByTestId("installation-health-cleared-period");

    expect(
      readText(within(row).getByTestId("changed-shortly-before-change")),
    ).toBe(
      asRead(
        `${formatHistoryMoment(upgradedAt)}: Version changed from 18.1.0 to 18.2.0.`,
      ),
    );
  });

  test("a record the Workers stopped writing says since when, and the answer is still today's", async () => {
    const lastCheckAt: string = hoursAgo(3);

    respondWith({
      doctor: answerOf(busyFacts()),
      history: historyOf([], { isRecording: false, lastCheckAt }),
    });

    await renderIn("en");

    expect(
      readText(screen.getByTestId("installation-health-not-recorded")),
    ).toBe(
      asRead(
        `No check has been recorded since ${formatHistoryMoment(
          lastCheckAt,
        )}. The Workers may have stopped.`,
      ),
    );
    expect(screen.getAllByRole("listitem")).toHaveLength(4);
  });

  test("a record that cannot be read never hides what needs attention", async () => {
    respondWith({
      doctor: answerOf(busyFacts()),
      history: new HTTPErrorResponse(500, { message: "No record." }, {}),
    });

    await renderIn("en");

    expect(screen.getAllByRole("listitem")).toHaveLength(4);
    expect(screen.queryByTestId("installation-health-cleared")).toBeNull();
    expect(screen.queryByTestId("installation-health-not-recorded")).toBeNull();
    expect(
      screen.queryByTestId("installation-health-finding-since"),
    ).toBeNull();
    expect(screen.getByTestId("installation-health")).not.toHaveTextContent(
      "No record.",
    );
  });

  test("links the last 30 days, on OneUptime Health's History page", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const link: HTMLElement = screen.getByTestId(
      "installation-health-see-history",
    );

    expect(link.tagName).toBe("A");
    expect(readText(link)).toBe(FINDINGS_HISTORY_COPY.seeHistory);
    expect(link).toHaveAttribute("href", "/admin/health/history");
  });
});

/*
 * Every word the card can show: its own, each finding's title, words and
 * fix, and the checklist's titles and status words, which the card reuses.
 */
const CARD_WORDS: Array<string> = [
  INSTALLATION_HEALTH_COPY.title,
  INSTALLATION_HEALTH_COPY.description,
  INSTALLATION_HEALTH_COPY.allRight,
  INSTALLATION_HEALTH_COPY.loadError,
  INSTALLATION_HEALTH_COPY.loadFailed,
  INSTALLATION_HEALTH_COPY.readTheGuide,
  INSTALLATION_HEALTH_COPY.recheck,
  INSTALLATION_HEALTH_COPY.tryAgain,
  INSTALLATION_HEALTH_COPY.checkedAt,
  INSTALLATION_HEALTH_COPY.needFixing.other,
  INSTALLATION_HEALTH_COPY.toWatch.other,
  // What the Workers' record says on the card (#12786).
  FINDINGS_HISTORY_COPY.since,
  FINDINGS_HISTORY_COPY.alsoSeen.other,
  FINDINGS_HISTORY_COPY.clearedRecently,
  FINDINGS_HISTORY_COPY.neededFixing,
  FINDINGS_HISTORY_COPY.wasWarning,
  FINDINGS_HISTORY_COPY.needsFixing,
  FINDINGS_HISTORY_COPY.isWarning,
  FINDINGS_HISTORY_COPY.notRecordedSince,
  FINDINGS_HISTORY_COPY.seeHistory,
  // What changed on the server shortly before a finding began (#12800).
  INSTANCE_CHANGE_COPY.changedShortlyBefore,
  INSTANCE_CHANGE_COPY.changeAt,
  INSTANCE_CHANGE_COPY.versionChanged,
  INSTANCE_CHANGE_COPY.unknownVersion,
  INSTANCE_CHANGE_COPY.settingsChanged,
  INSTANCE_CHANGE_COPY.settingsChangedBy,
  INSTANCE_CHANGE_COPY.settingsChangedThrough,
  INSTANCE_CHANGE_COPY.migrationsRan.other,
  INSTANCE_CHANGE_COPY.moreChanges.other,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  // What the PostgreSQL findings say beyond their catalogue (#12770).
  ...INSTALLATION_HEALTH_POSTGRES_WORDS,
  // And what PostgreSQL's disk and its slots say, and their fixes (#12766).
  ...INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES,
  // And the PostgreSQL connections fix behind PgBouncer (#12913).
  ...INSTALLATION_HEALTH_PGBOUNCER_SENTENCES,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_REASON_WORDS,
  INSTALLATION_HEALTH_TLS_NOT_ISSUED_WORDS,
  ...Object.values(INSTALLATION_HEALTH_SERVED_CERTIFICATE_WORDS).flatMap(
    (variant: { words: string; fix: string } | null): Array<string> => {
      return variant ? [variant.words, variant.fix] : [];
    },
  ),
  ...Object.values(INSTALLATION_HEALTH_TLS_FIX_BY_CAUSE),
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  ...Object.values(INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX),
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_TABLES.other,
  INSTALLATION_HEALTH_CLICKHOUSE_INSERTS_KEPT_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_READ_ONLY_SESSION_EXPIRED_WORDS,
  INSTALLATION_HEALTH_CLICKHOUSE_QUEUED_FILES.other,
  INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX,
  // The same fix for each install (#12793).
  ...Object.values(INSTALLATION_HEALTH_CLICKHOUSE_AUTHENTICATION_FIX_ON),
  // Whether a server works the queues, and its fix for the install (#12927).
  ...Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS),
  ...Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX),
  ...Object.values(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX),
  INSTALLATION_HEALTH_SCHEDULED_JOBS.other,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  // The heartbeat someone outside watches (#12784), and the secret they may require (#16330).
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_WORDS,
  INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX,
  ...Object.values(INSTALLATION_HEALTH_SELF_HEARTBEAT_SECRET_FIX_ON),
  ...Object.values(INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE),
  // An upgrade that stopped, and its fix for the install (#12883).
  ...Object.values(INSTALLATION_HEALTH_UPGRADE_STUCK_FIX),
  // An upgrade under way, or whose runner went silent (#12883).
  ...Object.values(INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS),
  ...Object.values(INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS),
  ...Object.values(INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX),
  ...Object.values(INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS),
  // What the ClickHouse schema sync could not do, and its fix (#12891).
  ...Object.values(INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_WORDS),
  ...Object.values(INSTALLATION_HEALTH_CLICKHOUSE_SCHEMA_FIX),
  // The server's processes: how a run ended, and each fix for the install (#12763).
  ...Object.values(PROCESS_RESTARTING_WORDS),
  PROCESS_RESTART_TIMES.other,
  ...Object.values(PROCESS_LOG_FIXES),
  ...Object.values(PROCESS_MEMORY_FIXES),
  // The checks that could not run, by name, and why (#12759).
  UNCHECKED_COPY.summary.other,
  ...Object.values(INSTALLATION_HEALTH_CHECK_TITLES),
  ...Object.values(INSTALLATION_HEALTH_UNCHECKED_WORDS),
  ...Object.values(INSTALLATION_HEALTH_UNCHECKED_FIX),
  // A read or a ping that ran out of time, and its seconds (#12760).
  INSTALLATION_HEALTH_SECONDS.other,
  ...Object.values(INSTALLATION_HEALTH_SLOW_PING_WORDS),
  // Why a datastore does not answer, and its fix for the install (#12767).
  ...INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES,
  INSTALLATION_HEALTH_MESSAGING_CHANNEL_FAILING_SINCE_WORDS,
  // A failing channel's words with why (#12942).
  ...Object.values(INSTALLATION_HEALTH_SETUP_REASON_WORDS),
  // A newer release, by what lies in between (#12885).
  ...Object.values(INSTALLATION_HEALTH_UPDATE_WORDS),
  INSTALLATION_HEALTH_BREAKING_CHANGES.other,
  // A datastore's version, by what it is and where it runs (#12893).
  DATASTORE_VERSION_TITLE,
  ...Object.values(DATASTORE_VERSION_WORDS).flatMap(
    (words: Record<string, string>): Array<string> => {
      return Object.values(words);
    },
  ),
  ...Object.values(INSTALLATION_HEALTH_WORDS).flatMap(
    (words: { title: string; words: string; fix: string }): Array<string> => {
      return [words.title, words.words, words.fix];
    },
  ),
  // Lost telemetry, by why, and the times OneUptime was not receiving (#12761).
  ...Object.values(TELEMETRY_LOST_WORDS).flatMap(
    (words: { words: string; fix: string }): Array<string> => {
      return [words.words, words.fix];
    },
  ),
  ...Object.values(NOT_RECEIVING_WORDS),
  NOT_RECEIVING_TIMES.other,
  // The telemetry OneUptime refuses now, and why (#12764).
  VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
  TELEMETRY_REFUSED_MORE_PROJECTS.other,
  // Whether the clocks OneUptime compares agree (#12781).
  CLOCK_SKEW_BEHIND_WORDS,
  CLOCK_SKEW_SECONDS.other,
  // A probe whose clock is ahead of OneUptime's (#12967).
  PROBE_CLOCK_SKEW_AHEAD_WORDS,
  ...SERVER_SETUP_CHECKS.map((check: { title: string }): string => {
    return check.title;
  }),
  // The Slack and Microsoft Teams apps' findings, a problem each (#12944).
  ...Object.values(WORKSPACE_APP_TITLES),
  ...Object.values(WORKSPACE_APP_PROBLEM_WORDS).flatMap(
    (words: { words: string; fix: string }): Array<string> => {
      return [words.words, words.fix];
    },
  ),
  ...Object.values(SERVER_SETUP_STATUS_WORDS).flatMap(
    (byStatus: Record<string, string | undefined>): Array<string> => {
      return Object.values(byStatus).filter(
        (words: string | undefined): words is string => {
          return Boolean(words);
        },
      );
    },
  ),
];

// Names that are the same in every language.
const SAME_EVERYWHERE: Array<string> = ["PostgreSQL", "ClickHouse", "Valkey"];

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders, in its own language",
    (language: string) => {
      const locale: Locale = readLocale(language);
      const english: Locale = readLocale("en");

      for (const words of CARD_WORDS) {
        expect({ words, english: english[words] }).toEqual({
          words,
          english: words,
        });
        expect({ language, words, has: typeof locale[words] }).toEqual({
          language,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[words])).sort()).toEqual(
          getTemplatePlaceholders(words).sort(),
        );

        // A sentence is always the language's own; a title may be a loanword ("Version", "Backups").
        if (
          !SAME_EVERYWHERE.includes(words) &&
          words.includes(" ") &&
          words.endsWith(".")
        ) {
          expect({ language, words, same: locale[words] === words }).toEqual({
            language,
            words,
            same: false,
          });
        }
      }
    },
  );

  test.each(["de", "fa", "ja"])(
    "the card reads in %s",
    async (language: string) => {
      respond(answerOf(busyFacts()));

      await renderIn(language);

      const locale: Locale = readLocale(language);
      const card: HTMLElement = screen.getByTestId("installation-health");
      const text: string = withoutIsolateMarks(card.textContent || "");

      expect(text).toContain(
        String(
          locale[
            INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.Valkey].words
          ],
        ),
      );
      expect(text).toContain(String(locale[INSTALLATION_HEALTH_SETUP_FIX]));
      expect(text).toContain(
        String(
          locale[
            INSTALLATION_HEALTH_WORDS[
              InstallationHealthFindingId.UpdateAvailable
            ].words
          ],
        )
          .replace("{{current}}", "14.0.100")
          .replace("{{latest}}", "14.0.108"),
      );
      expect(text).not.toContain("does not answer");
    },
  );
});
