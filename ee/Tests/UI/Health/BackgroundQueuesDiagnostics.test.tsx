import BackgroundQueues, {
  resolveQueueDelayedAndScheduled,
} from "../../../AdminDashboard/Health/BackgroundQueues";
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
    scheduled: 0,
    repeatable: 0,
    total: 92_428,
    error: false,
  },
  {
    name: "Workflow",
    waiting: 0,
    active: 1,
    completed: 1_240,
    failed: 0,
    delayed: 11,
    scheduled: 1,
    repeatable: 1,
    total: 1_253,
    error: false,
  },
  {
    name: "Worker",
    waiting: 3,
    active: 2,
    completed: 4_128,
    failed: 4,
    delayed: 0,
    scheduled: 277,
    repeatable: 277,
    total: 4_414,
    error: false,
  },
  {
    name: "WorkerNotifications",
    waiting: 1,
    active: 1,
    completed: 500,
    failed: 1,
    delayed: 0,
    scheduled: 19,
    repeatable: 19,
    total: 522,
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
    expect(screen.getByText("2/5 queues healthy")).toBeInTheDocument();
    expect(screen.getByText("Across 4 active queues")).toBeInTheDocument();
    expect(screen.getByText("3 queues need attention")).toBeInTheDocument();
    expect(
      screen.getByText("Retries & deferred in 1 queue"),
    ).toBeInTheDocument();
    expect(screen.getByText("Cron schedules in 3 queues")).toBeInTheDocument();

    // Problems-first order: BrokenQueue (error), Worker (4 failed), WorkerNotifications (1 failed), Workflow (11 delayed), Telemetry (0 delayed).
    const rows: Array<HTMLElement> = screen.getAllByRole("row").slice(1);
    const orderedNames: Array<string> = rows.map((row: HTMLElement): string => {
      return within(row).getAllByRole("cell")[0]!.textContent || "";
    });
    expect(orderedNames).toEqual([
      "BrokenQueue",
      "Worker",
      "WorkerNotifications",
      "Workflow",
      "Telemetry",
    ]);

    // Filter to Needs attention only (drops Workflow and Telemetry).
    fireEvent.click(
      screen.getByRole("button", { name: "Needs attention (3)" }),
    );
    expect(screen.queryByText("Telemetry")).not.toBeInTheDocument();
    expect(screen.queryByText("Workflow")).not.toBeInTheDocument();
    expect(screen.getByText("Worker")).toBeInTheDocument();
    expect(screen.getByText("BrokenQueue")).toBeInTheDocument();

    // Filter to Delayed only (keeps only Workflow with genuine delayed retries, never Worker with 277 scheduled crons).
    fireEvent.click(screen.getByRole("button", { name: "Delayed (1)" }));
    expect(screen.getByText("Workflow")).toBeInTheDocument();
    expect(screen.queryByText("Worker")).not.toBeInTheDocument();
    expect(screen.queryByText("Telemetry")).not.toBeInTheDocument();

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
    expect(screen.getByText("Workflow")).toBeInTheDocument();
  });

  test("renders mobile cards on compact viewports with separate Delayed and Scheduled stats", async () => {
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
          queues={[SAMPLE_QUEUES[2]!, SAMPLE_QUEUES[1]!]}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(screen.getAllByText("View failures")).toHaveLength(1);
    // Both Delayed and Scheduled labels appear on each mobile card (plus summary tiles).
    expect(screen.getAllByText("Delayed").length).toBeGreaterThanOrEqual(3);
    expect(screen.getAllByText("Scheduled").length).toBeGreaterThanOrEqual(3);
    expect(screen.getAllByText("277").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("11").length).toBeGreaterThanOrEqual(1);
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
            queues={[SAMPLE_QUEUES[2]!]}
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

describe("BackgroundQueues — Delayed vs Scheduled separation (#13006)", () => {
  afterEach(() => {
    cleanup();
  });

  test("resolveQueueDelayedAndScheduled handles separated API payloads and legacy payloads cleanly", () => {
    // New API payload: already separated.
    expect(
      resolveQueueDelayedAndScheduled({
        delayed: 11,
        scheduled: 1,
        repeatable: 1,
      }),
    ).toEqual({ delayed: 11, scheduled: 1 });

    expect(
      resolveQueueDelayedAndScheduled({
        delayed: 0,
        scheduled: 277,
        repeatable: 277,
      }),
    ).toEqual({ delayed: 0, scheduled: 277 });

    // Legacy API payload during rolling upgrade (no `scheduled` field, `delayed` includes `repeatable`).
    expect(
      resolveQueueDelayedAndScheduled({
        delayed: 12,
        repeatable: 1,
      }),
    ).toEqual({ delayed: 11, scheduled: 1 });

    expect(
      resolveQueueDelayedAndScheduled({
        delayed: 277,
        repeatable: 277,
      }),
    ).toEqual({ delayed: 0, scheduled: 277 });

    // Legacy mid-promotion window where raw delayed temporarily dips below repeatable: clamps to 0.
    expect(
      resolveQueueDelayedAndScheduled({
        delayed: 122,
        repeatable: 127,
      }),
    ).toEqual({ delayed: 0, scheduled: 127 });

    // Missing / null fields.
    expect(resolveQueueDelayedAndScheduled({ delayed: 4 })).toEqual({
      delayed: 4,
      scheduled: null,
    });
    expect(resolveQueueDelayedAndScheduled({})).toEqual({
      delayed: null,
      scheduled: null,
    });
  });

  test("displays separate Delayed and Scheduled columns without inflating Delayed with recurring crons", async () => {
    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={[
            {
              name: "Workflow",
              waiting: 0,
              active: 1,
              completed: 1_240,
              failed: 0,
              delayed: 11,
              scheduled: 1,
              repeatable: 1,
              total: 1_253,
              error: false,
            },
            {
              name: "Worker",
              waiting: 0,
              active: 0,
              completed: 4_128,
              failed: 0,
              delayed: 0,
              scheduled: 277,
              repeatable: 277,
              total: 4_405,
              error: false,
            },
          ]}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    const rows: Array<HTMLElement> = screen.getAllByRole("row");
    /*
     * Column headers include Delayed and Scheduled as separate columns
     * (positions 5 and 6), after the Workers column (#12927).
     */
    const headers: Array<string> = within(rows[0]!)
      .getAllByRole("columnheader")
      .map((cell: HTMLElement): string => {
        return cell.getAttribute("aria-label") || cell.textContent || "";
      });
    expect(headers.slice(0, 9)).toEqual([
      "Queue",
      "Status",
      "Workers",
      "Waiting",
      "Active",
      "Delayed",
      "Scheduled",
      "Failed",
      "Completed",
    ]);

    // Row 1 (sorted first because delayed=11 > 0): Workflow -> Delayed: 11, Scheduled: 1.
    const workflowCells: Array<HTMLElement> = within(rows[1]!).getAllByRole(
      "cell",
    );
    expect(workflowCells[0]!.textContent).toBe("Workflow");
    expect(workflowCells[5]!.textContent).toBe("11");
    expect(workflowCells[6]!.textContent).toBe("1");

    // Row 2: Worker -> Delayed: 0, Scheduled: 277.
    const workerCells: Array<HTMLElement> = within(rows[2]!).getAllByRole(
      "cell",
    );
    expect(workerCells[0]!.textContent).toBe("Worker");
    expect(workerCells[5]!.textContent).toBe("0");
    expect(workerCells[6]!.textContent).toBe("277");

    // KPI summaries show 11 Delayed and 278 Scheduled (not 289 Delayed).
    expect(
      screen.getByText("Retries & deferred in 1 queue"),
    ).toBeInTheDocument();
    expect(screen.getByText("Cron schedules in 2 queues")).toBeInTheDocument();
    expect(screen.getByText("278")).toBeInTheDocument();
    expect(screen.queryByText("289")).not.toBeInTheDocument();
  });

  test("hides the Delayed filter pill and shows calm empty subtitles when only scheduled crons exist", async () => {
    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={[
            {
              name: "Worker",
              waiting: 0,
              active: 0,
              completed: 4_128,
              failed: 0,
              delayed: 0,
              scheduled: 277,
              repeatable: 277,
              total: 4_405,
              error: false,
            },
          ]}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    expect(screen.getByText("No jobs running")).toBeInTheDocument();
    expect(screen.getByText("No retries or deferred jobs")).toBeInTheDocument();
    expect(screen.getByText("Cron schedules in 1 queue")).toBeInTheDocument();
    expect(screen.getByText("No failing queues")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /^Delayed \(/ }),
    ).not.toBeInTheDocument();
  });

  test("handles legacy API payloads without a scheduled field gracefully during rolling upgrades", async () => {
    const i18nInstance: i18n = await createI18nFor("en");

    render(
      <I18nextProvider i18n={i18nInstance}>
        <BackgroundQueues
          queues={[
            {
              name: "Workflow",
              waiting: 0,
              active: 0,
              completed: 100,
              failed: 0,
              delayed: 12,
              repeatable: 1,
              total: 112,
              error: false,
            },
            {
              name: "Worker",
              waiting: 0,
              active: 0,
              completed: 200,
              failed: 0,
              delayed: 277,
              repeatable: 277,
              total: 477,
              error: false,
            },
          ]}
          isRefreshing={false}
          onRefresh={(): void => {
            return undefined;
          }}
        />
      </I18nextProvider>,
    );

    const rows: Array<HTMLElement> = screen.getAllByRole("row").slice(1);
    const workflowCells: Array<HTMLElement> = within(rows[0]!).getAllByRole(
      "cell",
    );
    expect(workflowCells[0]!.textContent).toBe("Workflow");
    expect(workflowCells[5]!.textContent).toBe("11");
    expect(workflowCells[6]!.textContent).toBe("1");

    const workerCells: Array<HTMLElement> = within(rows[1]!).getAllByRole(
      "cell",
    );
    expect(workerCells[0]!.textContent).toBe("Worker");
    expect(workerCells[5]!.textContent).toBe("0");
    expect(workerCells[6]!.textContent).toBe("277");
  });
});
