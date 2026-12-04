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

import InstallationHealthSummary, {
  INSTALLATION_HEALTH_API_ROUTE,
  INSTALLATION_HEALTH_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import { UNCHECKED_COPY } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/UncheckedChecks";
import HealthIndex from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Index";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_DEADLINE_SECONDS,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_SLOW_PING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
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
import { JSONObject } from "../../../Types/JSON";
import {
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_CHECKS,
  SERVER_SETUP_STATUS_WORDS,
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
} from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import { getTemplatePlaceholders } from "../../../Types/Translator";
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

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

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

    expect(screen.getByText(INSTALLATION_HEALTH_COPY.title)).toBeVisible();
    expect(
      screen.getByTestId("installation-health-all-right"),
    ).toHaveTextContent("Everything looks right.");
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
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
      "Valkey does not answer, so background jobs and live updates stop.",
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
        version: {
          current: "14.0.108",
          latest: "14.0.108",
          isUpdateAvailable: false,
          isUpdateCheckDisabled: false,
        },
        serverSetup: null,
        // Valkey did not list its connections: who works the queues is not known.
        queues: [{ name: "Worker", waiting: 0, workers: null, overdue: null }],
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
    expect(
      screen.getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("1 warning");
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
            seconds: { count: 1, ...INSTALLATION_HEALTH_DEADLINE_SECONDS },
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

  test("its description names npm run doctor as a command, with a copy button", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    const description: HTMLElement = screen.getByTestId(
      "installation-health-description",
    );
    const command: HTMLElement = within(description).getByTestId(
      "error-where-to-look-command",
    );

    expect(command.querySelector("code")).toHaveTextContent("npm run doctor");
    expect(command.querySelector("code")).toHaveAttribute("dir", "ltr");
    expect(within(command).getByRole("button")).toHaveAccessibleName("Copy");
    expect(description.textContent).toBe(INSTALLATION_HEALTH_COPY.description);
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
    expect(
      within(email).getByRole("link", { name: INSTALLATION_HEALTH_SETUP_FIX }),
    ).toHaveAttribute("href", "/admin/setup");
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

    const guide: HTMLElement = within(
      screen.getByTestId(
        `installation-health-${InstallationHealthFindingId.UpdateAvailable}`,
      ),
    ).getByRole("link", { name: "Read the guide" });

    expect(guide).toHaveAttribute("href", "/docs/installation/upgrading");
    expect(guide).toHaveAttribute("target", "_blank");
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

    expect(within(card).getByTestId("error-what-failed")).toHaveTextContent(
      INSTALLATION_HEALTH_COPY.loadFailed,
    );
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
      expect(mockGet).toHaveBeenCalledTimes(3);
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

  test("an answer that is not one says so too", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderIn("en");

    expect(screen.getByTestId("installation-health")).toHaveTextContent(
      INSTALLATION_HEALTH_COPY.loadError,
    );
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

  test("shows Fix and Warn summary pills, checkedAt timestamp, and Re-check reloads in place", async () => {
    respond(answerOf(busyFacts()));

    await renderIn("en");

    // busyFacts produces 2 Fix (Valkey, setup-email) and 2 Warn (ClickHouse disk, UpdateAvailable).
    expect(
      screen.getByTestId("installation-health-fix-count"),
    ).toHaveTextContent("2 fixes");
    expect(
      screen.getByTestId("installation-health-warn-count"),
    ).toHaveTextContent("2 warnings");
    expect(
      screen.getByTestId("installation-health-checked-at"),
    ).toHaveTextContent(/Checked /);

    // Clicking Re-check re-fetches /admin/health/doctor in place and updates findings.
    respond({ findings: [], checked: [], version: {}, checkedAt: EARLIER });

    await act(async () => {
      screen
        .getByRole("button", { name: INSTALLATION_HEALTH_COPY.recheck })
        .click();
    });
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("installation-health-all-right")).toBeVisible();
    expect(screen.queryByTestId("installation-health-fix-count")).toBeNull();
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
    const later: Array<HTMLElement> = screen.queryAllByText(
      "Available on every edition",
    );

    expect(card).toBeVisible();
    expect(later.length).toBeGreaterThan(0);
    expect(
      card.compareDocumentPosition(later[0]!) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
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
  INSTALLATION_HEALTH_COPY.checkedAt,
  INSTALLATION_HEALTH_COPY.fixCount.other,
  INSTALLATION_HEALTH_COPY.warnCount.other,
  INSTALLATION_HEALTH_SETUP_FIX,
  INSTALLATION_HEALTH_POSTGRES_REPLICA_FALLBACK_WORDS,
  INSTALLATION_HEALTH_TLS_RENEWAL_FAILING_WORDS,
  INSTALLATION_HEALTH_TLS_EXPIRING_WORDS,
  INSTALLATION_HEALTH_LICENSE_GRACE_WORDS,
  INSTALLATION_HEALTH_LICENSE_EXPIRING_WORDS,
  // Whether a server works the queues, and its fix for the install (#12927).
  ...Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS),
  ...Object.values(INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX),
  ...Object.values(INSTALLATION_HEALTH_QUEUE_BACKLOG_FIX),
  INSTALLATION_HEALTH_SCHEDULED_JOBS.other,
  INSTALLATION_HEALTH_OWN_CHECKS_CAPACITY_WORDS,
  // The heartbeat someone outside watches (#12784).
  INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
  ...Object.values(INSTALLATION_HEALTH_SELF_HEARTBEAT_LINE),
  // The checks that could not run, by name, and why (#12759).
  UNCHECKED_COPY.summary.other,
  ...Object.values(INSTALLATION_HEALTH_CHECK_TITLES),
  ...Object.values(INSTALLATION_HEALTH_UNCHECKED_WORDS),
  ...Object.values(INSTALLATION_HEALTH_UNCHECKED_FIX),
  // A read or a ping that ran out of time, and its seconds (#12760).
  INSTALLATION_HEALTH_DEADLINE_SECONDS.other,
  ...Object.values(INSTALLATION_HEALTH_SLOW_PING_WORDS),
  ...Object.values(INSTALLATION_HEALTH_WORDS).flatMap(
    (words: { title: string; words: string; fix: string }): Array<string> => {
      return [words.title, words.words, words.fix];
    },
  ),
  ...SERVER_SETUP_CHECKS.map((check: { title: string }): string => {
    return check.title;
  }),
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
