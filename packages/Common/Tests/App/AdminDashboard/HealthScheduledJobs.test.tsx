import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * ONEUPTIME HEALTH > SCHEDULED JOBS (#12929), on every edition: each
 * scheduled job with its schedule, its last run, how that ended, how long
 * it took and how many runs in a row failed - the jobs that need a look
 * first, a failing job's last error under its row - read from
 * GET /admin/health/scheduled-jobs, with no OpenTelemetry exporter. Jobs
 * that could not be read say why, never that all is well.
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

import HealthScheduledJobs from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ScheduledJobs";
import HealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import { EVERY_EDITION_HEALTH_TOOLS } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CommunityHealthOverview";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import RouteMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/RouteMap";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  ScheduledJobOutcome,
  ScheduledJobRunRecord,
  ScheduledJobState,
  ScheduledJobsAnswer,
  ScheduledJobsAnswerJob,
  ScheduledJobsNotCheckedReason,
} from "../../../Types/InstallationHealth/ScheduledJobsHealth";
import { JSONObject } from "../../../Types/JSON";
import { getTemplatePlaceholders } from "../../../Types/Translator";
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

const CHECKED_AT: string = "2026-12-04T12:00:00.000Z";

function record(
  overrides: Partial<ScheduledJobRunRecord> = {},
): ScheduledJobRunRecord {
  return {
    attemptedAt: "2026-12-04T11:59:00.000Z",
    outcome: ScheduledJobOutcome.Success,
    startedAt: "2026-12-04T11:59:00.000Z",
    finishedAt: "2026-12-04T11:59:02.000Z",
    durationMs: 2000,
    succeededAt: "2026-12-04T11:59:02.000Z",
    failedAt: null,
    error: null,
    failuresInARow: 0,
    skipsInARow: 0,
    ...overrides,
  };
}

function job(
  overrides: Partial<ScheduledJobsAnswerJob> = {},
): ScheduledJobsAnswerJob {
  return {
    name: "Monitor:KeepCurrentStateConsistent",
    schedule: "* * * * *",
    queue: "Worker",
    isCritical: false,
    dispatchedBy: null,
    intervalMs: 60 * 1000,
    record: record(),
    state: ScheduledJobState.Ok,
    notRunningSince: null,
    ...overrides,
  };
}

// Four jobs, the worst first, as the server lists them.
const ANSWER: ScheduledJobsAnswer = {
  isChecked: true,
  reason: null,
  recordsSince: "2026-11-01T00:00:00.000Z",
  checkedAt: CHECKED_AT,
  jobs: [
    job({
      name: "Certificates:Renew",
      schedule: "0 * * * *",
      intervalMs: 60 * 60 * 1000,
      record: record({ attemptedAt: "2026-12-04T08:00:00.000Z" }),
      state: ScheduledJobState.NotRunning,
      notRunningSince: "2026-12-04T08:00:00.000Z",
    }),
    job({
      name: "DataRetention:DeleteOldLogs",
      record: record({
        outcome: ScheduledJobOutcome.Failed,
        failedAt: "2026-12-04T11:59:02.000Z",
        error: "connect ECONNREFUSED 10.0.0.4:5432",
        failuresInARow: 4,
      }),
      state: ScheduledJobState.Failing,
    }),
    job({
      name: "OwnerNotifications:Monitor",
      dispatchedBy: "OwnerNotifications:Dispatch",
      record: null,
      state: ScheduledJobState.NoRunYet,
    }),
    job({
      name: "Telemetry:Compact",
      record: record({
        outcome: ScheduledJobOutcome.TimedOut,
        failedAt: "2026-12-04T11:59:02.000Z",
        error: "Telemetry:Compact was still running past its time limit.",
        failuresInARow: 1,
      }),
    }),
  ],
};

const respond: (answer: ScheduledJobsAnswer) => void = (
  answer: ScheduledJobsAnswer,
): void => {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      JSON.parse(JSON.stringify(answer)) as JSONObject,
      {},
    ),
  );
};

async function renderIn(
  locale: string,
  element: React.ReactElement = <HealthScheduledJobs />,
): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

function pageText(): string {
  return withoutIsolateMarks(document.body.textContent || "");
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the scheduled jobs", () => {
  test("are asked of the scheduled jobs route", async () => {
    respond(ANSWER);

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      /\/admin\/health\/scheduled-jobs$/,
    );
  });

  test("each with its queue, schedule and how its last run went, the worst first", async () => {
    respond(ANSWER);

    await renderIn("en");

    const text: string = pageText();

    for (const name of [
      "Certificates:Renew",
      "DataRetention:DeleteOldLogs",
      "OwnerNotifications:Monitor",
      "Telemetry:Compact",
    ]) {
      expect(text).toContain(name);
    }

    expect(text.indexOf("Certificates:Renew")).toBeLessThan(
      text.indexOf("DataRetention:DeleteOldLogs"),
    );
    expect(text).toContain("Worker queue");
    expect(text).toContain("Not running");
    expect(text).toContain("Failing");
    expect(text).toContain("No run yet");
    expect(text).toContain("Timed out");
    // A job its dispatcher runs says so, in place of a schedule.
    expect(text).toContain(
      "When OwnerNotifications:Dispatch finds work for it",
    );
  });

  test("a job whose runs failed has its last error under its row", async () => {
    respond(ANSWER);

    await renderIn("en");

    const errors: Array<string> = screen
      .getAllByTestId("admin-health-scheduled-job-error")
      .map((note: HTMLElement): string => {
        return withoutIsolateMarks(note.textContent || "");
      });

    expect(
      errors.some((note: string): boolean => {
        return note.includes("connect ECONNREFUSED 10.0.0.4:5432");
      }),
    ).toBe(true);
    expect(
      errors.some((note: string): boolean => {
        return note.includes("was still running past its time limit");
      }),
    ).toBe(true);
  });

  test("that could not be read say why, and list nothing", async () => {
    respond({
      isChecked: false,
      reason: ScheduledJobsNotCheckedReason.RecordsUnreadable,
      recordsSince: null,
      checkedAt: CHECKED_AT,
      jobs: [],
    });

    await renderIn("en");

    expect(
      screen.getByTestId("admin-health-scheduled-jobs-not-checked"),
    ).toHaveTextContent(
      "Valkey, which keeps the record of each run, could not be read. Check that Valkey is running, then refresh.",
    );
    expect(pageText()).not.toContain("Succeeded");
  });

  test("on a server that runs none of the jobs' code, say where to look", async () => {
    respond({
      isChecked: false,
      reason: ScheduledJobsNotCheckedReason.NoJobsHere,
      recordsSince: null,
      checkedAt: CHECKED_AT,
      jobs: [],
    });

    await renderIn("en");

    expect(
      screen.getByTestId("admin-health-scheduled-jobs-not-checked"),
    ).toHaveTextContent(
      "Open OneUptime Health on a server that runs every feature",
    );
  });

  test("a read that fails says what failed, never that all is well", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Valkey is not connected" } as JSONObject,
        {},
      ),
    );

    await renderIn("en");

    expect(pageText()).toContain("Valkey is not connected");
    expect(pageText()).not.toContain("No scheduled jobs yet.");
  });
});

describe("the page", () => {
  test("is OneUptime Health > Scheduled Jobs, and the Health menu and the tools of every edition open it", async () => {
    expect((RouteMap[PageMap.HEALTH_SCHEDULED_JOBS] as Route).toString()).toBe(
      "/admin/health/scheduled-jobs",
    );

    await renderIn("en", <HealthSideMenu />);

    expect(screen.getByText("Scheduled Jobs").closest("a")).toHaveAttribute(
      "href",
      "/admin/health/scheduled-jobs",
    );
    expect(
      EVERY_EDITION_HEALTH_TOOLS.some((tool: { page: PageMap }): boolean => {
        return tool.page === PageMap.HEALTH_SCHEDULED_JOBS;
      }),
    ).toBe(true);
  });
});

/*
 * Every word the page can show. The integrator translates new words
 * (until then each holds its English text): here, each is in every
 * language, with its placeholders.
 */
const PAGE_WORDS: Array<string> = [
  "Scheduled Jobs",
  "Scheduled Job",
  "Each scheduled job's last run, how it ended, and the jobs that keep failing.",
  "Every job this server runs on a schedule, and how its last run went.",
  "Every job this server runs on a schedule, and how its last run went. The jobs that need a look come first.",
  "The server that answered does not run the background jobs' code, so it cannot list them. Open OneUptime Health on a server that runs every feature, such as the app.",
  "Valkey, which keeps the record of each run, could not be read. Check that Valkey is running, then refresh.",
  "Job",
  "Schedule",
  "Last Run",
  "Outcome",
  "Took",
  "Failures in a Row",
  "{{queue}} queue",
  "When {{job}} finds work for it",
  "Not running",
  "Failing",
  "Skipped",
  "No run yet",
  "Succeeded",
  "Failed",
  "Timed out",
  "No scheduled jobs yet.",
  "Last error, {{time}}: {{error}}",
];

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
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
      }
    },
  );
});
