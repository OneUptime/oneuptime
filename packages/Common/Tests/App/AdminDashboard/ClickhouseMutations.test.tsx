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
 * Mutations and merges, on the ClickHouse page of every edition (#12791).
 *
 * The failed-mutation finding sends the admin here. The card lists the
 * mutations ClickHouse has not finished (GET
 * /admin/health/clickhouse-mutations): for one that failed, why, and the
 * statement that kills that one; then the merges running and the settings
 * that bound inserts and merges. It says so when ClickHouse does not
 * answer, and when the answer could not be read, with Try again.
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

import ClickhouseMutations, {
  CLICKHOUSE_MUTATIONS_API_ROUTE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseMutations";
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

const FAILED: JSONObject = {
  checked: true,
  unfinished: 2,
  failed: 1,
  mutations: [
    {
      database: "oneuptime",
      table: "LogItemV2",
      mutationId: "mutation_7.txt",
      partsToDo: 12,
      createdAt: "2026-12-04T08:00:00.000Z",
      failedAt: "2026-12-04T09:00:00.000Z",
      failReason: "Code: 243. Not enough space on disk.",
    },
    {
      database: "oneuptime",
      table: "SpanItemV2",
      mutationId: "mutation_8.txt",
      partsToDo: 1,
      createdAt: "2026-12-04T08:30:00.000Z",
      failedAt: null,
      failReason: null,
    },
  ],
  activeMerges: 4,
  settings: [
    { name: "background_pool_size", value: "16" },
    { name: "max_concurrent_insert_queries", value: "0" },
  ],
};

async function renderCard(): Promise<void> {
  const instance: i18n = await english();

  render(
    <I18nextProvider i18n={instance}>
      <ClickhouseMutations />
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

describe("Mutations and merges", () => {
  test("asks the mutations route, and draws the card's lines while it waits", async () => {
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
        <ClickhouseMutations />
      </I18nextProvider>,
    );

    expect(screen.getByText("Mutations and merges")).toBeInTheDocument();
    expect(
      screen.getByTestId("clickhouse-mutations-skeleton"),
    ).toBeInTheDocument();

    const url: URL = (mockGet.mock.calls[0]?.[0] as { url: URL }).url;
    const pathname: string = new globalThis.URL(url.toString()).pathname;

    expect(pathname.slice(pathname.indexOf("/admin/health/"))).toBe(
      CLICKHOUSE_MUTATIONS_API_ROUTE,
    );

    resolve(answer(FAILED));
    await flush();

    expect(
      screen.queryByTestId("clickhouse-mutations-skeleton"),
    ).not.toBeInTheDocument();
  });

  test("a failed mutation says why, with the statement that kills that one", async () => {
    mockGet.mockResolvedValue(answer(FAILED));

    await renderCard();

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "clickhouse-mutation",
    );

    expect(rows).toHaveLength(2);

    const failed: HTMLElement = rows[0] as HTMLElement;

    expect(failed).toHaveTextContent("oneuptime.LogItemV2");
    expect(failed).toHaveTextContent("mutation_7.txt");
    expect(failed).toHaveTextContent("12 parts left to change");
    expect(failed).toHaveTextContent(
      /Failed on .+: Code: 243\. Not enough space on disk\./,
    );
    expect(failed).toHaveTextContent(
      "To kill it, run this with clickhouse-client:",
    );
    expect(
      within(failed).getByTestId("clickhouse-mutation-kill"),
    ).toHaveTextContent(
      "KILL MUTATION WHERE database = 'oneuptime' AND table = 'LogItemV2' AND mutation_id = 'mutation_7.txt';",
    );

    // Unfinished, and not failed: nothing to kill.
    const unfinished: HTMLElement = rows[1] as HTMLElement;

    expect(unfinished).toHaveTextContent("oneuptime.SpanItemV2");
    expect(unfinished).toHaveTextContent("1 part left to change");
    expect(
      within(unfinished).queryByTestId("clickhouse-mutation-failed"),
    ).not.toBeInTheDocument();
  });

  test("says the merges running, and the settings that bound inserts and merges", async () => {
    mockGet.mockResolvedValue(answer(FAILED));

    await renderCard();

    expect(screen.getByTestId("clickhouse-merges")).toHaveTextContent(
      "4 merges are running.",
    );
    expect(screen.getByTestId("clickhouse-insert-settings")).toHaveTextContent(
      "background_pool_size = 16",
    );
    expect(screen.getByTestId("clickhouse-insert-settings")).toHaveTextContent(
      "max_concurrent_insert_queries = 0",
    );

    cleanup();
    mockGet.mockResolvedValue(
      answer({ ...FAILED, activeMerges: 1, settings: [] }),
    );

    await renderCard();

    expect(screen.getByTestId("clickhouse-merges")).toHaveTextContent(
      "1 merge is running.",
    );
    expect(
      screen.queryByTestId("clickhouse-insert-settings"),
    ).not.toBeInTheDocument();
  });

  test("says when no mutation is unfinished", async () => {
    mockGet.mockResolvedValue(
      answer({ ...FAILED, unfinished: 0, failed: 0, mutations: [] }),
    );

    await renderCard();

    expect(screen.getByTestId("clickhouse-mutations-none")).toHaveTextContent(
      "No mutation is unfinished or failed.",
    );
  });

  test("says when ClickHouse does not answer", async () => {
    mockGet.mockResolvedValue(
      answer({
        checked: false,
        unfinished: null,
        failed: null,
        mutations: [],
        activeMerges: null,
        settings: [],
      }),
    );

    await renderCard();

    expect(
      screen.getByTestId("clickhouse-mutations-not-checked"),
    ).toHaveTextContent(
      "ClickHouse does not answer, so its mutations could not be read.",
    );
    expect(screen.queryByTestId("clickhouse-merges")).not.toBeInTheDocument();
  });

  test("an error says why, and Refresh reads them again", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        { error: "ClickHouse did not answer in 30 seconds." },
        {},
      ),
    );
    mockGet.mockResolvedValueOnce(answer(FAILED));

    await renderCard();

    expect(
      screen.getByText("ClickHouse did not answer in 30 seconds.", {
        exact: false,
      }),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getAllByTestId("clickhouse-mutation")).toHaveLength(2);
  });

  test("an answer that is not one says to reload", async () => {
    mockGet.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, "<html>" as unknown as JSONObject, {}),
    );

    await renderCard();

    expect(
      screen.getByText(
        "ClickHouse's mutations could not be read. Reload the page to try again.",
        { exact: false },
      ),
    ).toBeInTheDocument();
  });

  test("links the guide that shows how to run clickhouse-client", async () => {
    mockGet.mockResolvedValue(answer(FAILED));

    await renderCard();

    expect(
      screen.getByText("How to run clickhouse-client").closest("a"),
    ).toHaveAttribute(
      "href",
      expect.stringContaining(ONEUPTIME_HEALTH_GUIDES.clickhouseMutations),
    );
  });
});
