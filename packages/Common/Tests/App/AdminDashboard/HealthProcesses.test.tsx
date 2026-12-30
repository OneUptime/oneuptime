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
 * ONEUPTIME HEALTH > PROCESSES (#12763): every server process that reports
 * now, with its role, its host, its version and its restarts in the last
 * hour, and the runs that ended in the last day with how each ended - a
 * failed start with its error's first line. Read from GET
 * /admin/health/processes on every edition. With Valkey away it says it
 * cannot list them, never that none run.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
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

// A self-hosted server, whatever config.env says.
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

import HealthProcesses, {
  PROCESSES_API_ROUTE,
  PROCESSES_COPY,
  PROCESS_END_WORDS,
  ProcessesCards,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/Processes";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import ProcessHealthUtil, {
  PROCESS_ROLE_MISSING_WORDS,
  ProcessBootRecord,
  ProcessEnd,
  ProcessFleet,
  ProcessView,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { JSONObject } from "../../../Types/JSON";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";
import { linksIn } from "../Dashboard/SideMenuHarness";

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

const NOW: number = Date.parse("2026-12-04T12:00:00.000Z");
const MINUTE: number = 60 * 1000;
const MB: number = 1000 * 1000;

const at: (minutesAgo: number) => string = (minutesAgo: number): string => {
  return new Date(NOW - minutesAgo * MINUTE).toISOString();
};

function view(overrides: Partial<ProcessView> = {}): ProcessView {
  return {
    bootId: "app-now",
    hostname: "oneuptime-app-1",
    role: "all",
    version: "18.2.0",
    startedAt: at(1),
    reportedAt: at(0),
    heapUsedBytes: 412 * MB,
    heapLimitBytes: 2100 * MB,
    rssBytes: 600 * MB,
    memoryLimitBytes: null,
    longestGcPauseMs: 4,
    samples: [{ heapPercent: 20, longestStallMs: 10 }],
    ...overrides,
  };
}

function bootRecord(overrides: Partial<ProcessBootRecord>): ProcessBootRecord {
  return {
    bootId: "app-now",
    hostname: "oneuptime-app-1",
    role: "all",
    version: "18.2.0",
    startedAt: at(1),
    at: at(1),
    event: "started",
    error: null,
    previous: null,
    ...overrides,
  };
}

const CLICKHOUSE_ERROR: string =
  "Authentication failed: password is incorrect, or there is no user with such name.";

/*
 * The app killed once out of memory, a worker that failed to start on a
 * wrong ClickHouse password and runs now, a telemetry writer stopped on
 * purpose, and the ingest pods gone without a word.
 */
function busyFleet(): ProcessFleet {
  return ProcessHealthUtil.getFleet({
    views: [
      view(),
      // Of a release from 18.8.0 on: no heap, and a container with a limit.
      view({
        bootId: "worker-now",
        hostname: "oneuptime-worker-1",
        role: "worker",
        startedAt: at(20),
        heapUsedBytes: null,
        heapLimitBytes: null,
        memoryLimitBytes: 2100 * MB,
        samples: [{ heapPercent: null, memoryPercent: 29, longestStallMs: 10 }],
      }),
      view({
        bootId: "ingest-1",
        hostname: "oneuptime-ingest-1",
        role: "ingest",
        startedAt: at(200),
        reportedAt: at(15),
      }),
    ],
    records: [
      bootRecord({ bootId: "app-before", startedAt: at(90), at: at(90) }),
      bootRecord({
        previous: {
          bootId: "app-before",
          version: "18.2.0",
          startedAt: at(90),
          reportedAt: at(2),
          memoryPercent: 98,
        },
      }),
      bootRecord({
        bootId: "worker-failed",
        hostname: "oneuptime-worker-1",
        role: "worker",
        startedAt: at(30),
        at: at(29),
        event: ProcessEnd.FailedToStart,
        error: CLICKHOUSE_ERROR,
      }),
      bootRecord({
        bootId: "worker-now",
        hostname: "oneuptime-worker-1",
        role: "worker",
        startedAt: at(20),
        at: at(20),
      }),
      bootRecord({
        bootId: "writer-1",
        hostname: "oneuptime-telemetry-writer-0",
        role: "telemetry-writer",
        startedAt: at(300),
        at: at(40),
        event: ProcessEnd.Stopped,
      }),
    ],
    nowMs: NOW,
    installKind: "kubernetes",
  });
}

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

const answerOf: (fleet: ProcessFleet | null) => JSONObject = (
  fleet: ProcessFleet | null,
): JSONObject => {
  return JSON.parse(JSON.stringify({ processes: fleet })) as JSONObject;
};

async function renderIn(
  locale: string,
  element: React.ReactElement = <ProcessesCards />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

const text: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return withoutIsolateMarks(element.textContent || "");
};

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the processes", () => {
  test("ask the processes route", async () => {
    respond(answerOf(busyFleet()));

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      new RegExp(`${PROCESSES_API_ROUTE}$`),
    );
  });

  test("every running process, with its role, host, version, memory and restarts", async () => {
    respond(answerOf(busyFleet()));

    await renderIn("en");

    const app: HTMLElement = screen.getByTestId("process-all-oneuptime-app-1");

    expect(text(within(app).getByTestId("process-role"))).toBe("app");
    expect(text(within(app).getByTestId("process-host"))).toBe(
      "oneuptime-app-1",
    );
    expect(text(within(app).getByTestId("process-version"))).toBe(
      "Version18.2.0",
    );
    expect(text(within(app).getByTestId("process-heap"))).toBe(
      "Heap412 MB of 2.1 GB",
    );
    // Its container has no limit.
    expect(text(within(app).getByTestId("process-memory"))).toBe(
      "Memory600 MB",
    );
    expect(text(within(app).getByTestId("process-restarts"))).toBe(
      "Restarts in the last hour1",
    );

    const worker: HTMLElement = screen.getByTestId(
      "process-worker-oneuptime-worker-1",
    );

    expect(text(within(worker).getByTestId("process-role"))).toBe("worker");
    expect(within(worker).queryByTestId("process-heap")).toBeNull();
    expect(text(within(worker).getByTestId("process-memory"))).toBe(
      "Memory600 MB of 2.1 GB",
    );
  });

  test("a role gone without a word is said first", async () => {
    respond(answerOf(busyFleet()));

    await renderIn("en");

    expect(text(screen.getByTestId("process-missing-ingest"))).toMatch(
      /^No ingest process has reported since .+, and the last ones did not stop cleanly: oneuptime-ingest-1\.$/,
    );
  });

  test("every run that ended in the last day, and how: a failed start keeps its first error line", async () => {
    respond(answerOf(busyFleet()));

    await renderIn("en");

    const runs: HTMLElement = screen.getByTestId("process-runs");

    expect(
      within(runs)
        .getAllByRole("listitem")
        .map((item: HTMLElement): string | null => {
          return item.getAttribute("data-end");
        }),
    ).toEqual([
      ProcessEnd.Unclean,
      ProcessEnd.FailedToStart,
      ProcessEnd.Stopped,
    ]);

    const killed: HTMLElement = screen.getByTestId("process-run-app-before");

    expect(text(within(killed).getByTestId("process-run-end"))).toBe(
      "Ended without a clean shutdown",
    );
    expect(text(within(killed).getByTestId("process-run-memory"))).toBe(
      "Probably out of memory: it last used 98% of its memory.",
    );

    const failed: HTMLElement = screen.getByTestId("process-run-worker-failed");

    expect(text(within(failed).getByTestId("process-run-end"))).toBe(
      "Failed to start",
    );
    expect(text(within(failed).getByTestId("process-run-error"))).toBe(
      CLICKHOUSE_ERROR,
    );

    const stopped: HTMLElement = screen.getByTestId("process-run-writer-1");

    expect(text(within(stopped).getByTestId("process-run-end"))).toBe(
      "Stopped",
    );
    expect(within(stopped).queryByTestId("process-run-memory")).toBeNull();
  });

  test("with nothing ended, it says so", async () => {
    respond(
      answerOf(
        ProcessHealthUtil.getFleet({
          views: [view()],
          records: [],
          nowMs: NOW,
          installKind: "docker-compose",
        }),
      ),
    );

    await renderIn("en");

    expect(screen.getByTestId("process-runs-none")).toHaveTextContent(
      PROCESSES_COPY.noneEnded,
    );
  });

  test("with Valkey away, it says it cannot list them, never that none run", async () => {
    respond(answerOf(null));

    await renderIn("en");

    expect(screen.getByTestId("processes-not-read")).toHaveTextContent(
      PROCESSES_COPY.notRead,
    );
    expect(screen.queryByTestId("processes-none-running")).toBeNull();
    expect(screen.queryByTestId("process-runs")).toBeNull();
  });

  test("a read that fails says what failed, and Try again reads it again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        422,
        { message: "Only master admins can see this." },
        {},
      ),
    );

    await renderIn("en");

    expect(screen.getByTestId("processes")).toHaveTextContent(
      "Only master admins can see this.",
    );

    respond(answerOf(busyFleet()));

    await act(async () => {
      screen.getByTestId("refresh-button").click();
    });
    await flush();

    expect(screen.getByTestId("process-all-oneuptime-app-1")).toBeVisible();
  });

  test("an answer that is not one says so too", async () => {
    respond({ html: "<p>proxy error</p>" });

    await renderIn("en");

    expect(screen.getByTestId("processes")).toHaveTextContent(
      PROCESSES_COPY.loadFailed,
    );
  });
});

describe("the page", () => {
  test("is OneUptime Health > Processes, where the process findings link, and the Health menu opens it", async () => {
    respond(answerOf(busyFleet()));

    await renderIn("en", <HealthProcesses />);

    expect(screen.getByTestId("processes")).toBeVisible();
    expect((RouteMap[PageMap.HEALTH_PROCESSES] as Route).toString()).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.processes,
    );

    cleanup();
    await renderIn("en", <HealthSideMenu />);

    expect(screen.getByText("Processes").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/processes",
    );
  });

  /*
   * Every edition gets it from the Health menu, OneUptime Health's only menu
   * since the landing page's grid of tools went (#12795). It is the first
   * of the parts under Components, as its tile is the first on Overview
   * (#13562).
   */
  test("is in the Health menu of every edition, first under Components", async () => {
    await renderIn("en", <HealthSideMenu />);

    expect(linksIn("Components")[0]).toEqual({
      title: "Processes",
      href: "/admin/health/processes",
    });
  });
});

// Every word the page can show: its description went with the grid (#12795).
const PAGE_WORDS: Array<string> = [
  "Processes",
  ...Object.values(PROCESSES_COPY),
  ...Object.values(PROCESS_END_WORDS),
  PROCESS_ROLE_MISSING_WORDS,
];

/*
 * The words a language says as English does, as the Admin Dashboard's guard
 * lets it (AdminOwnPagesStringsLocales): "Heap" is a loanword in these
 * languages, and German, French, Danish and Swedish write "Version" as
 * English does.
 */
const SAME_AS_ENGLISH_IN: Readonly<Record<string, ReadonlyArray<string>>> = {
  de: ["Heap", "Version"],
  fr: ["Version"],
  es: ["Heap"],
  it: ["Heap"],
  pt: ["Heap"],
  nl: ["Heap"],
  da: ["Heap", "Version"],
  no: ["Heap"],
  sv: ["Heap", "Version"],
};

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders, in its own language",
    (language: string) => {
      const locale: Locale = readLocale(language);
      const english: Locale = readLocale("en");

      for (const words of PAGE_WORDS) {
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
        expect({
          language,
          words,
          same:
            locale[words] === words &&
            !(SAME_AS_ENGLISH_IN[language] || []).includes(words),
        }).toEqual({
          language,
          words,
          same: false,
        });
      }
    },
  );

  test("the restart finding's title is the catalogue's", () => {
    expect(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ProcessRestarting]
        .title,
    ).toBe("Process restarts");
  });
});
