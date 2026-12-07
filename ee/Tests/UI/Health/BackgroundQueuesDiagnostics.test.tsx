import BackgroundQueues from "../../../AdminDashboard/Health/BackgroundQueues";
import Clipboard from "Common/UI/Utils/Clipboard";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React from "react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const mockApiGet: jest.Mock = jest.fn();

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return String(err);
      },
    },
  };
});

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "packages/App/FeatureSet/AdminDashboard/src/Locales",
);

async function createI18nFor(language: string): Promise<i18n> {
  const translation: Record<string, unknown> = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;

  const instance: i18n = createInstance();
  await instance.init({
    lng: language,
    fallbackLng: "en",
    resources: {
      [language]: { translation },
    },
    interpolation: {
      escapeValue: false,
    },
  });

  return instance;
}

const SAMPLE_QUEUES: JSONArray = [
  {
    name: "Telemetry",
    waiting: 14,
    active: 4,
    completed: 92_410,
    failed: 0,
    delayed: 0,
    repeatable: 0,
    total: 92_428,
    error: false,
  },
  {
    name: "Worker",
    waiting: 3,
    active: 2,
    completed: 4_128,
    failed: 4,
    delayed: 127,
    repeatable: 127,
    total: 4_264,
    error: false,
  },
  {
    name: "WorkerNotifications",
    waiting: 1,
    active: 1,
    completed: 500,
    failed: 1,
    delayed: 10,
    repeatable: 10,
    total: 512,
    error: false,
  },
  {
    name: "BrokenQueue",
    error: true,
  },
];

const SAMPLE_FAILED_JOBS: JSONArray = [
  {
    id: "repeat:1909d25bb7143b23f3673f77e3d47384:1796529209000",
    name: "StatusPageCerts:OrderSSL",
    data: {},
    options: {
      attempts: 1,
      repeat: {
        count: 377,
        jobId: "StatusPageCerts-OrderSSL",
        pattern: "29 8,23,38,53 * * * *",
      },
    },
    failedReason:
      'Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit (ran 30m, waited 15m in queue). Last step: Requesting ACME certificate for status.acme.com.',
    failureCategory: "timeout",
    isSyntheticTimerStackTrace: true,
    lastStep: "Requesting ACME certificate for status.acme.com",
    waitDurationMs: 15 * 60 * 1000,
    runDurationMs: 30 * 60 * 1000,
    totalDurationMs: 45 * 60 * 1000,
    configuredTimeoutMs: 30 * 60 * 1000,
    repeatPattern: "29 8,23,38,53 * * * *",
    repeatCount: 377,
    stackTrace: [
      "Error: Job Timeout",
      "    at Timeout._onTimeout (/usr/src/Common/Server/Infrastructure/QueueWorker.ts:602:48)",
      "    at listOnTimeout (node:internal/timers:685:17)",
      "    at processTimers (node:internal/timers:618:7)",
    ].join("\n"),
    logs: [
      '[+0ms] Started "StatusPageCerts:OrderSSL" (limit: 30m)',
      "[+1s] Checking 12 status page domains",
      "[+10s] Ordering SSL for status.alpha.com (domain 1/12)",
      "[+25s] Ordering SSL for status.beta.com (domain 2/12)",
      "[+40s] Ordering SSL for status.gamma.com (domain 3/12)",
      "[+55s] Ordering SSL for status.delta.com (domain 4/12)",
      "[+2m] Ordering SSL for status.epsilon.com (domain 5/12)",
      "[+4m] Requesting ACME certificate for status.acme.com",
      "[+30m] Time limit of 30m reached",
    ],
    attemptsMade: 1,
    stalledCounter: 0,
    createdAt: "2026-12-06T03:38:00.000Z",
    processedAt: "2026-12-06T03:53:00.000Z",
    finishedAt: "2026-12-06T04:23:00.000Z",
  },
  {
    id: "stalled-77",
    name: "Workflow:Execute",
    data: { workflowId: "wf-9" },
    options: {},
    failedReason: "job stalled more than allowable limit",
    failureCategory: "stalled",
    isSyntheticTimerStackTrace: false,
    waitDurationMs: 500,
    runDurationMs: 120_000,
    attemptsMade: 2,
    stalledCounter: 2,
    createdAt: "2026-12-06T04:00:00.000Z",
    processedAt: "2026-12-06T04:00:00.500Z",
    finishedAt: "2026-12-06T04:02:00.500Z",
    logs: [],
    stackTrace: "",
  },
  {
    id: "err-101",
    name: "Alert:NotifySlack",
    data: { alertId: "al-42" },
    options: {},
    failedReason: "Slack webhook returned HTTP 503",
    failureCategory: "error",
    isSyntheticTimerStackTrace: false,
    waitDurationMs: 250,
    runDurationMs: 1_200,
    attemptsMade: 3,
    stalledCounter: 0,
    createdAt: "2026-12-06T04:10:00.000Z",
    processedAt: "2026-12-06T04:10:00.250Z",
    finishedAt: "2026-12-06T04:10:01.450Z",
    logs: [],
    stackTrace:
      "Error: Slack webhook returned HTTP 503\n    at sendSlack (/app/Slack.ts:12:5)",
  },
];

describe("BackgroundQueues diagnostics & Failed Jobs modal (#13007)", () => {
  const originalMatchMedia: typeof window.matchMedia | undefined =
    window.matchMedia;

  beforeEach(() => {
    mockApiGet.mockReset();
    mockApiGet.mockResolvedValue({
      isFailure: (): boolean => {
        return false;
      },
      data: {
        queueName: "Worker",
        failedJobs: SAMPLE_FAILED_JOBS,
      } as JSONObject,
    });
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    if (originalMatchMedia) {
      Object.defineProperty(window, "matchMedia", {
        writable: true,
        configurable: true,
        value: originalMatchMedia,
      });
    } else {
      delete (window as unknown as Record<string, unknown>)["matchMedia"];
    }
  });

  test("sorts problem queues first, filters by attention and name, and resets filters", async () => {
    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={SAMPLE_QUEUES}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    // Fleet health roll-up subtitles.
    expect(screen.getByText("1/4 queues healthy")).toBeInTheDocument();
    expect(screen.getByText("Across 3 active queues")).toBeInTheDocument();
    expect(screen.getByText("3 queues need attention")).toBeInTheDocument();
    expect(
      screen.getByText("137 scheduled repeatable jobs"),
    ).toBeInTheDocument();

    // Problems-first order: BrokenQueue (error), Worker (4 failed), WorkerNotifications (1 failed), Telemetry (0 failed).
    const rows: Array<HTMLElement> = screen.getAllByRole("row").slice(1);
    const orderedNames: Array<string> = rows.map((row: HTMLElement): string => {
      return within(row).getAllByRole("cell")[0]!.textContent || "";
    });
    expect(orderedNames).toEqual([
      "BrokenQueue",
      "Worker",
      "WorkerNotifications",
      "Telemetry",
    ]);

    // Filter to Needs attention only (drops Telemetry).
    fireEvent.click(
      screen.getByRole("button", { name: "Needs attention (3)" }),
    );
    expect(screen.queryByText("Telemetry")).not.toBeInTheDocument();
    expect(screen.getByText("Worker")).toBeInTheDocument();
    expect(screen.getByText("BrokenQueue")).toBeInTheDocument();

    // Search for a non-matching queue shows empty state and Reset filters restores everything.
    const searchInput: HTMLElement = screen.getByLabelText(
      "Filter queues by name...",
    );
    fireEvent.change(searchInput, { target: { value: "does-not-exist" } });
    expect(
      screen.getByText("No queues match your filter."),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Reset filters" }));
    expect(screen.getByText("Telemetry")).toBeInTheDocument();
    expect(screen.getByText("Worker")).toBeInTheDocument();
  });

  test("renders mobile cards on compact viewports without duplicating controls", async () => {
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      configurable: true,
      value: (query: string) => {
        return {
          matches: query.includes("639px"),
          media: query,
          addEventListener: jest.fn(),
          removeEventListener: jest.fn(),
        };
      },
    });

    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={[SAMPLE_QUEUES[1]!]}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(screen.getAllByText("View failures")).toHaveLength(1);
  });

  test("opens Failed Jobs modal with timing strip, category filters, execution logs, synthetic timer note, and clipboard copy", async () => {
    const copySpy: jest.SpyInstance = jest
      .spyOn(Clipboard, "copyToClipboard")
      .mockResolvedValue(true);

    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={SAMPLE_QUEUES}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    // Clicking the clickable failed-count link opens the modal for Worker.
    fireEvent.click(
      screen.getByRole("button", {
        name: "Inspect 4 failed jobs in Worker",
      }),
    );

    expect(
      await screen.findByText("Failed jobs · Worker queue"),
    ).toBeInTheDocument();

    // Wait for async failed-jobs response to render.
    expect(
      await screen.findByText("StatusPageCerts:OrderSSL"),
    ).toBeInTheDocument();
    expect(screen.getByText(/Every 15\s*m/)).toBeInTheDocument();
    expect(screen.getByText("Empty payload")).toBeInTheDocument();
    expect(
      screen.getByText("Requesting ACME certificate for status.acme.com"),
    ).toBeInTheDocument();
    expect(screen.getByText("Limit: 30m")).toBeInTheDocument();

    // Execution log preview shows 6 lines by default and expands to all 9 with aria-expanded.
    const logToggle: HTMLElement = screen.getByRole("button", {
      name: "Show all 9 log lines",
    });
    expect(logToggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(logToggle);
    expect(
      screen.getByRole("button", { name: "Show fewer log lines" }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(
      screen.getByText(/Checking 12 status page domains/),
    ).toBeInTheDocument();

    // Synthetic timer stack trace disclosure reveals explanatory note.
    const timerTraceToggle: HTMLElement = screen.getByRole("button", {
      name: /Show timer stack trace/i,
    });
    expect(timerTraceToggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(timerTraceToggle);
    expect(
      screen.getByText(/Timeout errors fire from Node's timer callback/i),
    ).toBeInTheDocument();

    // Copy diagnostics copies structured report via shared Clipboard helper.
    const copyButtons: Array<HTMLElement> = screen.getAllByRole("button", {
      name: "Copy diagnostics",
    });
    fireEvent.click(copyButtons[0]!);
    await waitFor(() => {
      expect(copySpy).toHaveBeenCalledTimes(1);
    });
    const copiedText: string = String(copySpy.mock.calls[0]?.[0] || "");
    expect(copiedText).toContain("Queue: Worker");
    expect(copiedText).toContain("Job: StatusPageCerts:OrderSSL");
    expect(copiedText).toContain("Category: timeout");

    // Category filter tabs filter accurately.
    fireEvent.click(screen.getByRole("button", { name: "Stalled (1)" }));
    expect(screen.getByText("Workflow:Execute")).toBeInTheDocument();
    expect(
      screen.queryByText("StatusPageCerts:OrderSSL"),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Errors (1)" }));
    expect(screen.getByText("Alert:NotifySlack")).toBeInTheDocument();
    expect(screen.queryByText("Workflow:Execute")).not.toBeInTheDocument();

    // Search filter inside modal.
    fireEvent.click(screen.getByRole("button", { name: "All (3)" }));
    const modalSearch: HTMLElement = screen.getByLabelText(
      "Filter by job name or error...",
    );
    fireEvent.change(modalSearch, { target: { value: "acme.com" } });
    expect(screen.getByText("StatusPageCerts:OrderSSL")).toBeInTheDocument();
    expect(screen.queryByText("Alert:NotifySlack")).not.toBeInTheDocument();
  });

  test("renders localized Failed Jobs diagnostics in German (de) and Persian (fa)", async () => {
    for (const lang of ["de", "fa"]) {
      cleanup();
      const i18nInstance: i18n = await createI18nFor(lang);
      const locale: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIR, `${lang}.json`), "utf8"),
      ) as Record<string, string>;

      render(
        <I18nextProvider i18n={i18nInstance}>
          <BackgroundQueues
            queues={[SAMPLE_QUEUES[1]!]}
            isRefreshing={false}
            onRefresh={(): void => {
              return undefined;
            }}
          />
        </I18nextProvider>,
      );

      fireEvent.click(screen.getByText(locale["View failures"]!));

      expect(
        await screen.findByText(locale["Empty payload"]!),
      ).toBeInTheDocument();
      expect(screen.getAllByText(locale["Queue wait"]!).length).toBeGreaterThan(
        0,
      );
      expect(
        screen.getAllByText(locale["Copy diagnostics"]!).length,
      ).toBeGreaterThan(0);
    }
  });
});
