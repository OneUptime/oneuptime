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
 * THE BACKGROUND JOBS THAT FAILED IN THE LAST HOUR, on the Background Queues
 * page of every edition (#12932): each job by queue and name, how many
 * times it failed in the last 15 minutes and the hour, when it last and
 * first did, and why it last did under its row - read from
 * GET /admin/health/job-failures, so the Community Edition needs no
 * support bundle to read why jobs fail. Never a job's data. Nothing at all
 * while no job failed; never "none failed" when the counts could not be
 * read.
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

import BackgroundJobFailuresSummary, {
  JOB_FAILURES_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/BackgroundJobFailuresSummary";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import {
  QueueJobFailureGroup,
  QueueJobFailuresAnswer,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";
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

const CHECKED_AT: string = "2026-12-04T12:40:30.000Z";

function failed(
  overrides: Partial<QueueJobFailureGroup> = {},
): QueueJobFailureGroup {
  return {
    queue: "WorkerNotifications",
    job: "Incident:SendNotificationToSubscribers",
    lastHour: 58,
    lastFifteenMinutes: 14,
    firstAt: "2026-12-04T11:41:00.000Z",
    lastAt: "2026-12-04T12:39:41.000Z",
    reason: "SMTP connection refused",
    ...overrides,
  };
}

// Two jobs, the most failing now first, as the server lists them.
const ANSWER: QueueJobFailuresAnswer = {
  isChecked: true,
  checkedAt: CHECKED_AT,
  jobs: [
    failed(),
    failed({
      queue: "RecordCreatedFollowUp",
      job: "RecordStateChangeFollowUp",
      lastHour: 3,
      lastFifteenMinutes: 0,
      lastAt: "2026-12-04T12:05:12.000Z",
      reason: "Monitor not found",
    }),
  ],
};

const respond: (answer: QueueJobFailuresAnswer) => void = (
  answer: QueueJobFailuresAnswer,
): void => {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      JSON.parse(JSON.stringify(answer)) as JSONObject,
      {},
    ),
  );
};

async function renderIn(locale: string): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <BackgroundJobFailuresSummary />
      </MemoryRouter>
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

describe("the background jobs that failed", () => {
  test("are asked of the job failures route", async () => {
    respond(ANSWER);

    await renderIn("en");

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;

    expect(new globalThis.URL(url.toString()).pathname).toMatch(
      /\/admin\/health\/job-failures$/,
    );
  });

  test("each with its queue, its failures and why it last failed, the most failing now first", async () => {
    respond(ANSWER);

    await renderIn("en");

    const text: string = pageText();

    expect(text).toContain(JOB_FAILURES_COPY.title);
    expect(text).toContain("Incident:SendNotificationToSubscribers");
    expect(text).toContain("WorkerNotifications queue");
    expect(text).toContain("RecordStateChangeFollowUp");
    expect(text).toContain("RecordCreatedFollowUp queue");
    expect(text.indexOf("Incident:SendNotificationToSubscribers")).toBeLessThan(
      text.indexOf("RecordStateChangeFollowUp"),
    );
    expect(text).toContain("58");
    expect(text).toContain("14");

    const reasons: Array<string> = screen
      .getAllByTestId("admin-health-job-failure-reason")
      .map((note: HTMLElement): string => {
        return withoutIsolateMarks(note.textContent || "");
      });

    expect(reasons).toEqual([
      "Last error: SMTP connection refused",
      "Last error: Monitor not found",
    ]);
  });

  test("show nothing at all while no job failed in the hour", async () => {
    respond({ isChecked: true, checkedAt: CHECKED_AT, jobs: [] });

    await renderIn("en");

    expect(pageText()).toBe("");
  });

  test("that could not be read say so, never that none failed", async () => {
    respond({ isChecked: false, checkedAt: CHECKED_AT, jobs: [] });

    await renderIn("en");

    expect(
      screen.getByTestId("admin-health-job-failures-not-checked"),
    ).toHaveTextContent(JOB_FAILURES_COPY.notChecked);
  });

  test("a read that fails says what failed", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Valkey is not connected" } as JSONObject,
        {},
      ),
    );

    await renderIn("en");

    expect(pageText()).toContain("Valkey is not connected");
  });
});

/*
 * Every word the card can show. The integrator translates new words
 * (until then each holds its English text): here, each is in every
 * language, with its placeholders.
 */
const CARD_WORDS: Array<string> = [
  JOB_FAILURES_COPY.title,
  JOB_FAILURES_COPY.description,
  JOB_FAILURES_COPY.notChecked,
  "Job",
  "{{queue}} queue",
  "Last 15 Minutes",
  "Last Hour",
  "Last Failed",
  "First Failed",
  "Failed Job",
  "Failed Jobs",
  "No failed jobs",
  "Last error: {{error}}",
  // Each row's Retry and Discard (#12933, HealthFailedJobActions).
  "Actions",
];

describe("in every language the Admin Dashboard speaks", () => {
  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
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
      }
    },
  );
});
