import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Why jobs failed, on the Background Queues page of every edition (#12785).
 *
 * The backlog finding sends the admin here, on the Community Edition too,
 * where the page drew only an upsell. The card lists each queue with
 * failed jobs (GET /admin/health/queue-failures): how many failed and
 * wait, and the reasons its latest failed jobs gave, the most frequent
 * first. It names a queue that could not be read, says so when Valkey does
 * not answer, and when the answer could not be read, with Try again.
 *
 * The admin API is a stand-in; the English locale is the real one.
 */

const mockGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockGet(...args);
      },
      // The message the error states, as the real one reads it.
      getFriendlyMessage: (err: unknown): string => {
        const message: unknown = (err as { message?: unknown } | null)?.message;

        return typeof message === "string" ? message : String(err);
      },
    },
  };
});

import QueueFailures, {
  QUEUE_FAILURES_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/QueueFailures";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";

const EN_LOCALE: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales/en.json",
);

async function english(): Promise<i18n> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(fs.readFileSync(EN_LOCALE, "utf8")) as Record<
          string,
          unknown
        >,
      },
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

const answer: (data: JSONObject) => HTTPResponse<JSONObject> = (
  data: JSONObject,
): HTTPResponse<JSONObject> => {
  return new HTTPResponse<JSONObject>(200, data, {});
};

const FAILING: JSONObject = {
  checked: true,
  queues: [
    {
      queueName: "Telemetry",
      failed: 40,
      waiting: 1200,
      reasons: [
        {
          reason: "Memory limit (total) exceeded",
          count: 3,
          lastFailedAt: "2026-12-04T11:00:00.000Z",
        },
        { reason: null, count: 1, lastFailedAt: null },
      ],
    },
    {
      queueName: "Worker",
      failed: 1,
      waiting: 1,
      reasons: [
        {
          reason: "connect ECONNREFUSED 10.0.0.4:5432",
          count: 1,
          lastFailedAt: "2026-12-04T10:00:00.000Z",
        },
      ],
    },
  ],
  unreadQueues: [],
};

async function renderCard(): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <QueueFailures />
    </I18nextProvider>,
  );

  await flush();
}

beforeEach(() => {
  mockGet.mockReset();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Why jobs failed", () => {
  test("asks the failed jobs route, and draws the card's lines while it waits", async () => {
    let resolve: (value: HTTPResponse<JSONObject>) => void = (): void => {};
    mockGet.mockReturnValue(
      new Promise<HTTPResponse<JSONObject>>(
        (done: (value: HTTPResponse<JSONObject>) => void): void => {
          resolve = done;
        },
      ),
    );

    const instance: i18n = await english();

    render(
      <I18nextProvider i18n={instance}>
        <QueueFailures />
      </I18nextProvider>,
    );

    expect(screen.getByText("Why jobs failed")).toBeInTheDocument();
    expect(screen.getByTestId("queue-failures-skeleton")).toBeInTheDocument();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      QUEUE_FAILURES_API_ROUTE,
    );

    resolve(answer(FAILING));
    await flush();

    expect(
      screen.queryByTestId("queue-failures-skeleton"),
    ).not.toBeInTheDocument();
  });

  test("each queue says how many jobs failed and wait, and the reasons they gave, the most frequent first", async () => {
    mockGet.mockResolvedValue(answer(FAILING));

    await renderCard();

    const queues: Array<HTMLElement> = screen.getAllByTestId(
      "queue-failures-queue",
    );

    expect(queues).toHaveLength(2);

    const telemetry: HTMLElement = queues[0] as HTMLElement;

    expect(
      within(telemetry).getByTestId("queue-failures-queue-name"),
    ).toHaveTextContent("Telemetry");
    expect(
      within(telemetry).getByTestId("queue-failures-counts"),
    ).toHaveTextContent("40 failed jobs · 1,200 jobs waiting");

    const reasons: Array<HTMLElement> = within(telemetry).getAllByTestId(
      "queue-failure-reason",
    );

    expect(reasons).toHaveLength(2);
    expect(reasons[0]).toHaveTextContent("Memory limit (total) exceeded");
    expect(reasons[0]).toHaveTextContent(/3 jobs, the last on .+/);
    // A job that gave no reason says so, without a time it does not know.
    expect(reasons[1]).toHaveTextContent("No reason given");
    expect(reasons[1]).toHaveTextContent(/^No reason given1 job$/);

    const worker: HTMLElement = queues[1] as HTMLElement;

    expect(
      within(worker).getByTestId("queue-failures-counts"),
    ).toHaveTextContent("1 failed job · 1 job waiting");
    expect(
      within(worker).getByTestId("queue-failure-reason"),
    ).toHaveTextContent(/1 job, on .+/);
  });

  test("says when no queue has failed jobs, and names one it could not read", async () => {
    mockGet.mockResolvedValue(
      answer({ checked: true, queues: [], unreadQueues: [] }),
    );

    await renderCard();

    expect(screen.getByTestId("queue-failures-none")).toHaveTextContent(
      "No queue has failed jobs.",
    );

    cleanup();
    mockGet.mockResolvedValue(
      answer({ checked: true, queues: [], unreadQueues: ["Workflow"] }),
    );

    await renderCard();

    // Not said to have none: it could not be read.
    expect(screen.queryByTestId("queue-failures-none")).not.toBeInTheDocument();
    expect(screen.getByTestId("queue-failures-unread")).toHaveTextContent(
      /The failed jobs of these queues could not be read: .*Workflow.*\./,
    );
  });

  test("says when PostgreSQL, which keeps the failed jobs, does not answer (#17287)", async () => {
    mockGet.mockResolvedValue(
      answer({ checked: false, queues: [], unreadQueues: [] }),
    );

    await renderCard();

    expect(screen.getByTestId("queue-failures-not-checked")).toHaveTextContent(
      "PostgreSQL does not answer, so the failed jobs could not be read.",
    );
  });

  test("an error says why, and Refresh reads them again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        { error: "Valkey did not answer in 30 seconds." },
        {},
      ),
    );
    mockGet.mockResolvedValueOnce(answer(FAILING));

    await renderCard();

    expect(
      screen.getByText("Valkey did not answer in 30 seconds.", {
        exact: false,
      }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getAllByTestId("queue-failures-queue")).toHaveLength(2);
  });

  test("an answer that is not one says to reload", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, "<html>" as unknown as JSONObject, {}),
    );

    await renderCard();

    expect(
      screen.getByText(
        "The failed jobs could not be read. Reload the page to try again.",
        { exact: false },
      ),
    ).toBeInTheDocument();
  });
});
