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
 * Lock waits, on the PostgreSQL page of every edition (#12785).
 *
 * The lock-wait finding sends the admin here, on the Community Edition
 * too, where the page drew only an upsell. The card lists each query that
 * waits, the query that holds its lock (GET
 * /admin/health/postgres-lock-waits), and the statements that end that
 * one. It says so when PostgreSQL does not answer, and when the answer
 * could not be read, with Try again.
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

import PostgresLockWaits, {
  POSTGRES_LOCK_WAITS_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/PostgresLockWaits";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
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

const WAITING: JSONObject = {
  checked: true,
  waits: [
    {
      waitingPid: 4211,
      waitingSeconds: 95,
      waitEvent: "Lock: transactionid",
      waitingQuery: 'UPDATE "Monitor" SET "name" = $1',
      blockingPid: 3990,
      blockingState: "idle in transaction",
      blockingSeconds: 1830,
      blockingQuery: 'SELECT * FROM "Monitor" FOR UPDATE',
    },
    {
      waitingPid: 4300,
      waitingSeconds: null,
      waitEvent: null,
      waitingQuery: null,
      blockingPid: 3991,
      blockingState: null,
      blockingSeconds: null,
      blockingQuery: null,
    },
  ],
};

async function renderCard(): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <PostgresLockWaits />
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

describe("Lock waits", () => {
  test("asks the lock waits route, and draws the card's lines while it waits", async () => {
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
        <PostgresLockWaits />
      </I18nextProvider>,
    );

    expect(screen.getByText("Lock waits")).toBeInTheDocument();
    expect(
      screen.getByTestId("postgres-lock-waits-skeleton"),
    ).toBeInTheDocument();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      POSTGRES_LOCK_WAITS_API_ROUTE,
    );

    resolve(answer(WAITING));
    await flush();

    expect(
      screen.queryByTestId("postgres-lock-waits-skeleton"),
    ).not.toBeInTheDocument();
  });

  test("a query that waits names the query that holds its lock, with the statements that end that one", async () => {
    mockGet.mockResolvedValue(answer(WAITING));

    await renderCard();

    const rows: Array<HTMLElement> =
      screen.getAllByTestId("postgres-lock-wait");

    expect(rows).toHaveLength(2);

    const first: HTMLElement = rows[0] as HTMLElement;

    expect(first).toHaveTextContent(
      /Process .*4211.* has waited .+ for a lock:/,
    );
    expect(first).toHaveTextContent("Lock: transactionid");
    expect(
      within(first).getByTestId("postgres-lock-wait-waiting-query"),
    ).toHaveTextContent('UPDATE "Monitor" SET "name" = $1');
    expect(first).toHaveTextContent(
      /Process .*3990.* holds it, in a transaction open for .+:/,
    );
    expect(
      within(first).getByTestId("postgres-lock-wait-blocking-state"),
    ).toHaveTextContent("idle in transaction");
    expect(
      within(first).getByTestId("postgres-lock-wait-blocking-query"),
    ).toHaveTextContent('SELECT * FROM "Monitor" FOR UPDATE');
    expect(first).toHaveTextContent(
      "To end the query that holds the lock, run the first statement with psql.",
    );

    const end: HTMLElement = within(first).getByTestId(
      "postgres-lock-wait-end",
    );

    expect(end).toHaveTextContent("SELECT pg_cancel_backend(3990);");
    expect(end).toHaveTextContent("SELECT pg_terminate_backend(3990);");

    // Without its times or statements: said without them.
    const second: HTMLElement = rows[1] as HTMLElement;

    expect(second).toHaveTextContent(/Process .*4300.* is waiting for a lock:/);
    expect(second).toHaveTextContent(/Process .*3991.* holds it:/);
    expect(
      within(second).getByTestId("postgres-lock-wait-blocking-query"),
    ).toHaveTextContent("No statement");
    expect(
      within(second).getByTestId("postgres-lock-wait-end"),
    ).toHaveTextContent("SELECT pg_terminate_backend(3991);");
  });

  test("says when no query is waiting", async () => {
    mockGet.mockResolvedValue(answer({ checked: true, waits: [] }));

    await renderCard();

    expect(screen.getByTestId("postgres-lock-waits-none")).toHaveTextContent(
      "No query is waiting on a lock.",
    );
  });

  test("says when PostgreSQL does not answer", async () => {
    mockGet.mockResolvedValue(answer({ checked: false, waits: [] }));

    await renderCard();

    expect(
      screen.getByTestId("postgres-lock-waits-not-checked"),
    ).toHaveTextContent(
      "PostgreSQL does not answer, so its lock waits could not be read.",
    );
  });

  test("an error says why, and Refresh reads them again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        { error: "PostgreSQL did not answer in 30 seconds." },
        {},
      ),
    );
    mockGet.mockResolvedValueOnce(answer(WAITING));

    await renderCard();

    expect(
      screen.getByText("PostgreSQL did not answer in 30 seconds.", {
        exact: false,
      }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getAllByTestId("postgres-lock-wait")).toHaveLength(2);
  });

  test("an answer that is not one says to reload", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, "<html>" as unknown as JSONObject, {}),
    );

    await renderCard();

    expect(
      screen.getByText(
        "PostgreSQL's lock waits could not be read. Reload the page to try again.",
        { exact: false },
      ),
    ).toBeInTheDocument();
  });

  test("links the guide that shows how to run psql", async () => {
    mockGet.mockResolvedValue(answer(WAITING));

    await renderCard();

    expect(screen.getByText("How to run psql").closest("a")).toHaveAttribute(
      "href",
      expect.stringContaining(ONEUPTIME_HEALTH_GUIDES.postgresLockWaits),
    );
  });
});
