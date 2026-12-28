import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * RETRY OR DISCARD FAILED BACKGROUND JOBS, FROM ONEUPTIME HEALTH (#12933),
 * on every edition:
 *
 *   - each job of the background jobs that failed in the last hour whose
 *     queue keeps failed jobs of it: Retry runs them at once, Discard asks
 *     first, naming how many of which job and queue - never a button for a
 *     job that keeps none;
 *   - the finding that says audit log entries could not be stored: Retry
 *     and Discard of every failed job of the audit log's queue, after which
 *     the page checks again.
 *
 * Each says what it did in a toast, and a refusal says why.
 */

const mockGet: MockFunction = getJestMockFunction();
const mockPost: MockFunction = getJestMockFunction();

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
      post: (...args: Array<unknown>): unknown => {
        return mockPost(...args);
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

import {
  AuditLogEntriesActions,
  FAILED_JOB_ACTIONS_COPY,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/FailedJobs/FailedJobActions";
import BackgroundJobFailuresSummary from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/BackgroundJobFailuresSummary";
import { FindingRow } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/InstallationHealthSummary";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES } from "../../../Types/InstallationHealth/QueueFailedJobsHealth";
import {
  QueueJobFailureGroup,
  QueueJobFailuresAnswer,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";
import { JSONObject } from "../../../Types/JSON";
import {
  getTemplatePlaceholders,
  PluralTemplate,
} from "../../../Types/Translator";
import Toast from "../../../UI/Utils/Toast";
import { readAdminDashboardLocale } from "../../Helpers/AdminDashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const WAIT: { timeout: number } = { timeout: 20000 };

async function instanceFor(locale: string): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: locale,
    fallbackLng: "en",
    resources: {
      en: { translation: readAdminDashboardLocale("en") },
      [locale]: { translation: readAdminDashboardLocale(locale) },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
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

async function renderIn(element: ReactElement): Promise<void> {
  const instance: i18n = await instanceFor("en");

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );

  await flush();
}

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
    kept: 3,
    ...overrides,
  };
}

// A job its queue keeps 3 failed jobs of, one that keeps none, one not counted.
const ANSWER: QueueJobFailuresAnswer = {
  isChecked: true,
  checkedAt: "2026-12-04T12:40:30.000Z",
  jobs: [
    failed(),
    failed({
      queue: "RecordCreatedFollowUp",
      job: "RecordStateChangeFollowUp",
      kept: 0,
    }),
    failed({ queue: "Worker", job: "Billing:Report", kept: null }),
  ],
};

function respondWithJobs(): void {
  mockGet.mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      JSON.parse(JSON.stringify(ANSWER)) as JSONObject,
      {},
    ),
  );
}

function answerAction(answer: JSONObject): void {
  mockPost.mockResolvedValue(new HTTPResponse<JSONObject>(200, answer, {}));
}

// What was posted: the route's path and the body.
function posted(index: number = 0): { path: string; data: unknown } {
  const request: { url: URL; data: unknown } = mockPost.mock.calls[
    index
  ]?.[0] as {
    url: URL;
    data: unknown;
  };

  return {
    path: new globalThis.URL(request.url.toString()).pathname,
    data: request.data,
  };
}

async function rowOf(job: string): Promise<HTMLElement> {
  const cell: HTMLElement = await screen.findByText(job, {}, WAIT);
  const row: HTMLElement | null = cell.closest("tr");

  if (!row) {
    throw new Error(`No table row holds ${job}.`);
  }

  return row;
}

// The audit log's finding, as the Admin Dashboard reads the server's answer.
function auditLogFinding(kept: number): InstallationHealthFinding {
  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: {
      isPostgresConnected: true,
      isClickhouseConnected: true,
      isValkeyConnected: true,
      migrations: { pending: 0, failure: null },
      clickhouseDisks: [],
      queues: [
        {
          name: "AuditLogWrite",
          waiting: 0,
          workers: 2,
          overdue: 0,
          failed: kept,
        },
      ],
      version: {
        current: "18.3.0",
        latest: null,
        isUpdateAvailable: false,
        isUpdateCheckDisabled: false,
      },
      serverSetup: null,
    },
    addressProof: null,
    checkedAt: "2026-12-04T12:00:00.000Z",
  });

  return InstallationHealthUtil.parseAnswer(
    JSON.parse(JSON.stringify(answer)),
  )!.findings.find((finding: InstallationHealthFinding): boolean => {
    return finding.id === InstallationHealthFindingId.AuditLogEntriesNotStored;
  })!;
}

// The global jest's spies, as the file's jest.mock and jest.spyOn are.
let success: jest.SpyInstance;
let info: jest.SpyInstance;
let error: jest.SpyInstance;

beforeEach(() => {
  mockGet.mockReset();
  mockPost.mockReset();
  success = jest.spyOn(Toast, "success").mockReturnValue("toast");
  info = jest.spyOn(Toast, "info").mockReturnValue("toast");
  error = jest.spyOn(Toast, "error").mockReturnValue("toast");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the background jobs that failed, retried or discarded", () => {
  test("a job its queue keeps failed jobs of offers Retry, and Discard in its menu; one that keeps none, or was not counted, offers neither", async () => {
    respondWithJobs();

    await renderIn(<BackgroundJobFailuresSummary />);

    const kept: HTMLElement = await rowOf(
      "Incident:SendNotificationToSubscribers",
    );

    expect(
      within(kept).getByRole("button", { name: FAILED_JOB_ACTIONS_COPY.retry }),
    ).toBeInTheDocument();
    expect(
      within(kept).getByTestId("row-actions-more-button"),
    ).toBeInTheDocument();

    for (const job of ["RecordStateChangeFollowUp", "Billing:Report"]) {
      const row: HTMLElement = await rowOf(job);

      expect(
        within(row).queryByRole("button", {
          name: FAILED_JOB_ACTIONS_COPY.retry,
        }),
      ).not.toBeInTheDocument();
      expect(
        within(row).queryByTestId("row-actions-more-button"),
      ).not.toBeInTheDocument();
    }
  });

  test("Retry runs the job's failed jobs at once, says how many, and reads the card again", async () => {
    respondWithJobs();
    answerAction({
      queue: "WorkerNotifications",
      job: "Incident:SendNotificationToSubscribers",
      action: "retry",
      count: 3,
    });

    await renderIn(<BackgroundJobFailuresSummary />);

    fireEvent.click(
      within(await rowOf("Incident:SendNotificationToSubscribers")).getByRole(
        "button",
        { name: FAILED_JOB_ACTIONS_COPY.retry },
      ),
    );
    await flush();

    await waitFor(() => {
      expect(success).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/queues\/WorkerNotifications\/failed-jobs\/retry$/,
      ),
      data: { job: "Incident:SendNotificationToSubscribers" },
    });
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "3 failed Incident:SendNotificationToSubscribers jobs run again",
    );
    await waitFor(() => {
      expect(mockGet).toHaveBeenCalledTimes(2);
    }, WAIT);
  });

  test("Discard asks first, naming how many of which job and queue, and removes them only once confirmed", async () => {
    respondWithJobs();
    answerAction({
      queue: "WorkerNotifications",
      job: "Incident:SendNotificationToSubscribers",
      action: "discard",
      count: 3,
    });

    await renderIn(<BackgroundJobFailuresSummary />);

    fireEvent.click(
      within(await rowOf("Incident:SendNotificationToSubscribers")).getByTestId(
        "row-actions-more-button",
      ),
    );
    await flush();
    fireEvent.click(
      await screen.findByRole(
        "menuitem",
        { name: new RegExp(FAILED_JOB_ACTIONS_COPY.discard) },
        WAIT,
      ),
    );
    await flush();

    const dialog: HTMLElement = await screen.findByTestId(
      "row-actions-dialog",
      {},
      WAIT,
    );

    expect(withoutIsolateMarks(dialog.textContent || "")).toContain(
      "Discard the 3 failed Incident:SendNotificationToSubscribers jobs the WorkerNotifications queue keeps? They are removed with their data, and never run.",
    );
    // Asking discards nothing.
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(within(dialog).getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(success).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted().path).toMatch(
      /\/admin\/health\/queues\/WorkerNotifications\/failed-jobs\/discard$/,
    );
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "3 failed Incident:SendNotificationToSubscribers jobs discarded",
    );
  });

  test("a refused retry says why", async () => {
    respondWithJobs();
    mockPost.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Connection is closed." } as JSONObject,
        {},
      ),
    );

    await renderIn(<BackgroundJobFailuresSummary />);

    fireEvent.click(
      within(await rowOf("Incident:SendNotificationToSubscribers")).getByRole(
        "button",
        { name: FAILED_JOB_ACTIONS_COPY.retry },
      ),
    );
    await flush();

    expect(
      await screen.findByText(/Connection is closed\./, {}, WAIT),
    ).toBeInTheDocument();
    expect(success).not.toHaveBeenCalled();
  });
});

describe("the audit log entries ClickHouse could not store, retried or discarded from their finding", () => {
  test("the finding offers Retry and Discard; no other finding does", async () => {
    await renderIn(<FindingRow finding={auditLogFinding(12)} />);

    expect(screen.getByTestId("audit-log-entries-actions")).toBeInTheDocument();
    expect(withoutIsolateMarks(document.body.textContent || "")).toContain(
      "At least 12 audit log entries could not be stored in ClickHouse. Each is kept until it is retried or discarded.",
    );

    cleanup();

    const other: InstallationHealthFinding = {
      ...auditLogFinding(12),
      id: InstallationHealthFindingId.BackgroundJobsFailing,
    };

    await renderIn(<FindingRow finding={other} />);

    expect(
      screen.queryByTestId("audit-log-entries-actions"),
    ).not.toBeInTheDocument();
  });

  test("Retry retries every failed job of the audit log's queue, says so, and checks again", async () => {
    answerAction({
      queue: "AuditLogWrite",
      job: null,
      action: "retry",
      count: 12,
    });
    const onActed: MockFunction = getJestMockFunction();

    await renderIn(
      <FindingRow finding={auditLogFinding(12)} onActed={onActed} />,
    );

    fireEvent.click(screen.getByTestId("audit-log-entries-retry"));
    await flush();

    await waitFor(() => {
      expect(onActed).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted()).toEqual({
      path: expect.stringMatching(
        /\/admin\/health\/queues\/AuditLogWrite\/failed-jobs\/retry$/,
      ),
      data: {},
    });
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "Retrying at least 12 audit log entries. They show in the audit log once ClickHouse stores them.",
    );
  });

  test("Discard asks first, says the entries are kept nowhere else, and discards them once confirmed", async () => {
    answerAction({
      queue: "AuditLogWrite",
      job: null,
      action: "discard",
      count: 1,
    });
    const onDone: MockFunction = getJestMockFunction();

    await renderIn(<AuditLogEntriesActions count={1} onDone={onDone} />);

    fireEvent.click(screen.getByTestId("audit-log-entries-discard"));
    await flush();

    expect(
      withoutIsolateMarks(
        screen.getByTestId("confirm-modal-description").textContent || "",
      ),
    ).toBe(
      "Discard at least 1 audit log entry that ClickHouse did not store? It is lost: it is kept nowhere else.",
    );
    expect(mockPost).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
    await flush();

    await waitFor(() => {
      expect(onDone).toHaveBeenCalledTimes(1);
    }, WAIT);

    expect(posted().path).toMatch(
      /\/admin\/health\/queues\/AuditLogWrite\/failed-jobs\/discard$/,
    );
    expect(withoutIsolateMarks(String(success.mock.calls[0]?.[0]))).toBe(
      "At least 1 audit log entry discarded",
    );
    expect(
      screen.queryByTestId("confirm-modal-description"),
    ).not.toBeInTheDocument();
  });

  test("a retry that finds none left says so, and a refused one says why without checking again", async () => {
    answerAction({
      queue: "AuditLogWrite",
      job: null,
      action: "retry",
      count: 0,
    });
    const onDone: MockFunction = getJestMockFunction();

    await renderIn(<AuditLogEntriesActions count={4} onDone={onDone} />);

    fireEvent.click(screen.getByTestId("audit-log-entries-retry"));
    await flush();

    await waitFor(() => {
      expect(info).toHaveBeenCalledTimes(1);
    }, WAIT);
    expect(String(info.mock.calls[0]?.[0])).toBe(
      FAILED_JOB_ACTIONS_COPY.nothingToRetry,
    );

    mockPost.mockResolvedValue(
      new HTTPErrorResponse(
        500,
        { message: "Connection is closed." } as JSONObject,
        {},
      ),
    );
    onDone.mockClear();

    fireEvent.click(screen.getByTestId("audit-log-entries-retry"));
    await flush();

    await waitFor(() => {
      expect(error).toHaveBeenCalledTimes(1);
    }, WAIT);
    expect(error.mock.calls[0]?.[0]).toBe(FAILED_JOB_ACTIONS_COPY.notRetried);
    expect(
      String(
        (error.mock.calls[0]?.[1] as { description?: unknown } | undefined)
          ?.description,
      ),
    ).toContain("Connection is closed.");
    expect(onDone).not.toHaveBeenCalled();
  });
});

/*
 * Every word these actions can show, on every edition and on the
 * Enterprise queue page. The integrator translates new words (until then
 * each holds its English text): here, each is in every language, with its
 * placeholders.
 */
const WORDS: Array<string> = [];
const PLURALS: Array<PluralTemplate> = [INSTALLATION_HEALTH_AUDIT_LOG_ENTRIES];

for (const value of Object.values(FAILED_JOB_ACTIONS_COPY)) {
  if (typeof value === "string") {
    WORDS.push(value);
  } else {
    PLURALS.push(value);
  }
}

const catalogue: { title: string; words: string; fix: string } =
  INSTALLATION_HEALTH_WORDS[
    InstallationHealthFindingId.AuditLogEntriesNotStored
  ];

WORDS.push(
  catalogue.title,
  catalogue.words,
  catalogue.fix,
  "Failed Jobs Retried",
  "Failed Jobs Discarded",
);

describe("in every language the Admin Dashboard speaks", () => {
  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
    (language: string) => {
      const locale: Record<string, unknown> = readAdminDashboardLocale(
        language,
      ) as Record<string, unknown>;
      const entries: Array<[string, string]> = [
        ...WORDS.map((words: string): [string, string] => {
          return [words, words];
        }),
        ...PLURALS.flatMap(
          (plural: PluralTemplate): Array<[string, string]> => {
            return [
              [plural.other, plural.other],
              [`${plural.other}_one`, plural.one],
            ];
          },
        ),
      ];

      for (const [key, english] of entries) {
        expect({ language, key, has: typeof locale[key] }).toEqual({
          language,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[key])).sort()).toEqual(
          getTemplatePlaceholders(english).sort(),
        );
      }
    },
  );
});
