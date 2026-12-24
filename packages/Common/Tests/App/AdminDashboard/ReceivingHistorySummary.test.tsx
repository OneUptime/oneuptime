import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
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
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * DOWNTIME AND LOST TELEMETRY, ON THE HISTORY PAGE OF EVERY EDITION (#12761).
 *
 * The card shows the last week of the two records OneUptime keeps of
 * itself: a strip with a lane for the times it was not receiving and one for
 * the telemetry it accepted and lost, then each, newest first, with its
 * start, end, length and cause. It draws the shape while it reads, says it
 * could not read rather than "none", and folds a long list.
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

import ReceivingHistorySummary, {
  RECEIVING_HISTORY_COPY,
  RECEIVING_HISTORY_LISTED,
  getReceivingHistoryItems,
  placeOnStrip,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ReceivingHistorySummary";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import ReceivingHistoryUtil, {
  RECEIVING_HISTORY_API_ROUTE,
  ReceivingHistory,
  ReceivingHistoryLossRecord,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import { JSONObject } from "../../../Types/JSON";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { ReceivingPeriod } from "../../../Utils/Telemetry/ReceivingGaps";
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

const MINUTE: number = 60_000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(NOW.getTime() + offsetMs);
};

const time: (offsetMs: number) => string = (offsetMs: number): string => {
  return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(at(offsetMs));
};

const period: (fromMs: number, toMs: number) => ReceivingPeriod = (
  fromMs: number,
  toMs: number,
): ReceivingPeriod => {
  return { startedAt: at(fromMs), lastReceivingAt: at(toMs) };
};

const historyOf: (data: {
  periods?: Array<ReceivingPeriod>;
  losses?: Array<ReceivingHistoryLossRecord>;
}) => ReceivingHistory = (data: {
  periods?: Array<ReceivingPeriod>;
  losses?: Array<ReceivingHistoryLossRecord>;
}): ReceivingHistory => {
  const periods: Array<ReceivingPeriod> = data.periods || [
    period(-10 * DAY, 0),
  ];

  return ReceivingHistoryUtil.fromLedgers({
    days: 7,
    now: NOW,
    periods: periods,
    latestReceivingAt:
      periods.length > 0 ? periods[periods.length - 1]!.lastReceivingAt : null,
    losses: data.losses || [],
  });
};

// A week with a restart of ten minutes and telemetry ClickHouse refused.
const BUSY_WEEK: ReceivingHistory = historyOf({
  periods: [period(-10 * DAY, -2 * DAY), period(-2 * DAY + 10 * MINUTE, 0)],
  losses: [
    {
      startedAt: at(-3 * HOUR),
      lastLostAt: at(-HOUR),
      lostBatches: 4210,
      reasons: {
        [TelemetryIngestLossReason.StorageRefused]: 4210,
        [TelemetryIngestLossReason.QueueLost]: 1,
      },
    },
  ],
});

const respond: (data: JSONObject) => void = (data: JSONObject): void => {
  mockGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

const answerOf: (history: ReceivingHistory) => JSONObject = (
  history: ReceivingHistory,
): JSONObject => {
  return JSON.parse(
    JSON.stringify(ReceivingHistoryUtil.toJSON(history)),
  ) as JSONObject;
};

async function renderIn(locale: string = "en"): Promise<void> {
  const instance: i18n = await instanceFor(locale);

  render(
    <I18nextProvider i18n={instance}>
      <MemoryRouter>
        <ReceivingHistorySummary />
      </MemoryRouter>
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

describe("the card", () => {
  test("reads the last week from the receiving route", async () => {
    respond(answerOf(BUSY_WEEK));

    await renderIn();

    expect(mockGet).toHaveBeenCalledTimes(1);

    const url: URL = (mockGet.mock.calls[0]![0] as { url: URL }).url;

    expect(url.toString()).toContain(RECEIVING_HISTORY_API_ROUTE);
    expect(
      screen.getByText(RECEIVING_HISTORY_COPY.title, { exact: true }),
    ).toBeVisible();
  });

  test("draws its shape while it reads, never 'none'", async () => {
    mockGet.mockReturnValue(new Promise<never>(() => {}));

    await renderIn();

    expect(screen.getByTestId("receiving-history-skeleton")).toBeVisible();
    expect(
      screen.queryByTestId("receiving-history-none"),
    ).not.toBeInTheDocument();
  });

  test("lists each time and each loss, newest first, with its start, end, length and cause", async () => {
    respond(answerOf(BUSY_WEEK));

    await renderIn();

    const rows: Array<HTMLElement> = within(
      screen.getByTestId("receiving-history-list"),
    ).getAllByRole("listitem");

    expect(rows).toHaveLength(2);

    // The loss, an hour ago, first.
    expect(rows[0]).toHaveAttribute("data-testid", "receiving-history-loss");
    expect(
      within(rows[0]!).getByTestId("receiving-history-when"),
    ).toHaveTextContent(`${time(-3 * HOUR)} to ${time(-HOUR)}`);
    expect(
      within(rows[0]!).getByTestId("receiving-history-when"),
    ).toHaveTextContent("2 hours");
    expect(
      within(rows[0]!).getByTestId("receiving-history-when"),
    ).toHaveTextContent("4,210 batches lost");
    expect(
      within(rows[0]!).getByTestId("receiving-history-cause"),
    ).toHaveTextContent(
      "ClickHouse refused it until OneUptime gave up. It waited in Valkey, which lost what it held.",
    );

    // Then the restart, two days ago.
    expect(rows[1]).toHaveAttribute("data-testid", "receiving-history-outage");
    expect(
      within(rows[1]!).getByTestId("receiving-history-when"),
    ).toHaveTextContent(`${time(-2 * DAY)} to ${time(-2 * DAY + 10 * MINUTE)}`);
    expect(
      within(rows[1]!).getByTestId("receiving-history-when"),
    ).toHaveTextContent("10 minutes");
    expect(
      within(rows[1]!).getByTestId("receiving-history-cause"),
    ).toHaveTextContent(RECEIVING_HISTORY_COPY.notReceivingCause);

    // Each in its own lane of the week.
    expect(
      screen.getAllByTestId("receiving-history-outage-lane-stretch"),
    ).toHaveLength(1);
    expect(
      screen.getAllByTestId("receiving-history-loss-lane-stretch"),
    ).toHaveLength(1);
  });

  test("a time going on now runs until now", async () => {
    respond(
      answerOf(historyOf({ periods: [period(-10 * DAY, -40 * MINUTE)] })),
    );

    await renderIn();

    const row: HTMLElement = screen.getByTestId("receiving-history-outage");

    expect(row).toHaveAttribute("data-ongoing", "true");
    expect(within(row).getByTestId("receiving-history-when")).toHaveTextContent(
      `${time(-40 * MINUTE)} until now`,
    );
  });

  test("a loss recorded before its batches and cause were kept says so, and counts none", async () => {
    respond(
      answerOf(
        historyOf({
          losses: [
            {
              startedAt: at(-3 * HOUR),
              lastLostAt: at(-HOUR),
              lostBatches: null,
              reasons: null,
            },
          ],
        }),
      ),
    );

    await renderIn();

    const row: HTMLElement = screen.getByTestId("receiving-history-loss");

    expect(
      within(row).getByTestId("receiving-history-when"),
    ).not.toHaveTextContent("lost");
    expect(
      within(row).getByTestId("receiving-history-cause"),
    ).toHaveTextContent(RECEIVING_HISTORY_COPY.unknownCause);
  });

  test("a loss of the queue's Valkey names the queues that held jobs then, the most first (#12773)", async () => {
    respond(
      answerOf(
        historyOf({
          losses: [
            {
              startedAt: at(-3 * HOUR),
              lastLostAt: at(-HOUR),
              // The queue's loss counts no batch: how many it held is not known.
              lostBatches: 0,
              reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
              lostQueues: { Workflow: 3, WorkerNotifications: 42 },
            },
          ],
        }),
      ),
    );

    await renderIn();

    expect(
      within(screen.getByTestId("receiving-history-loss")).getByTestId(
        "receiving-history-cause",
      ),
    ).toHaveTextContent(
      "It waited in Valkey, which lost what it held. The jobs waiting then were lost too, by queue: WorkerNotifications (42), Workflow (3).",
    );
  });

  test("a week with nothing in it says so", async () => {
    respond(answerOf(historyOf({})));

    await renderIn();

    expect(screen.getByTestId("receiving-history-none")).toHaveTextContent(
      RECEIVING_HISTORY_COPY.none,
    );
    expect(
      screen.queryByTestId("receiving-history-record-since"),
    ).not.toBeInTheDocument();
  });

  test("a record begun inside the week says since when", async () => {
    respond(answerOf(historyOf({ periods: [period(-2 * DAY, 0)] })));

    await renderIn();

    expect(
      screen.getByTestId("receiving-history-record-since"),
    ).toHaveTextContent(
      `OneUptime has kept this record since ${time(-2 * DAY)}.`,
    );
  });

  test("a record not begun yet is said, never 'none'", async () => {
    respond(answerOf(historyOf({ periods: [] })));

    await renderIn();

    expect(screen.getByTestId("receiving-history-no-record")).toBeVisible();
    expect(
      screen.queryByTestId("receiving-history-none"),
    ).not.toBeInTheDocument();
  });

  test("a record PostgreSQL could not be asked for is said, never 'none'", async () => {
    respond(
      JSON.parse(
        JSON.stringify(ReceivingHistoryUtil.uncheckedJSON(7)),
      ) as JSONObject,
    );

    await renderIn();

    expect(screen.getByTestId("receiving-history-not-checked")).toBeVisible();
    expect(
      screen.queryByTestId("receiving-history-none"),
    ).not.toBeInTheDocument();
  });

  test("a read the server refused says why, never 'none', and reads again on asking", async () => {
    mockGet.mockResolvedValueOnce(
      new HTTPErrorResponse(500, { message: "Postgres is slow" }, {}),
    );

    await renderIn();

    expect(screen.getByTestId("receiving-history")).toHaveTextContent(
      "Postgres is slow",
    );
    expect(
      screen.queryByTestId("receiving-history-none"),
    ).not.toBeInTheDocument();

    respond(answerOf(historyOf({})));
    fireEvent.click(screen.getByTestId("refresh-button"));
    await flush();

    expect(mockGet).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("receiving-history-none")).toBeVisible();
  });

  test("a failure nobody explained says what failed first", async () => {
    mockGet.mockResolvedValue(
      new HTTPErrorResponse(502, { message: "Bad Gateway" }, {}),
    );

    await renderIn();

    expect(screen.getByTestId("receiving-history")).toHaveTextContent(
      RECEIVING_HISTORY_COPY.loadFailed,
    );
  });

  test("an answer that is not the server's says to reload", async () => {
    respond({ html: "<html>proxy</html>" });

    await renderIn();

    expect(screen.getByTestId("receiving-history")).toHaveTextContent(
      RECEIVING_HISTORY_COPY.loadError,
    );
  });

  test("a long list shows the newest, and opens the rest", async () => {
    const restarts: Array<ReceivingPeriod> = [period(-10 * DAY, -6 * DAY)];

    // Twelve restarts of ten minutes, one every ten hours.
    for (let index: number = 0; index < 12; index++) {
      const from: number = -6 * DAY + index * 10 * HOUR + 10 * MINUTE;
      restarts.push(
        period(from, index === 11 ? 0 : from + 10 * HOUR - 10 * MINUTE),
      );
    }

    respond(answerOf(historyOf({ periods: restarts })));

    await renderIn();

    expect(screen.getAllByTestId("receiving-history-outage")).toHaveLength(
      RECEIVING_HISTORY_LISTED,
    );

    const more: HTMLElement = screen.getByTestId("receiving-history-more");

    expect(more).toHaveTextContent("2 more");

    fireEvent.click(more);

    expect(screen.getAllByTestId("receiving-history-outage")).toHaveLength(12);
    expect(
      screen.queryByTestId("receiving-history-more"),
    ).not.toBeInTheDocument();
  });

  test("reads in the reader's language", async () => {
    respond(answerOf(BUSY_WEEK));

    await renderIn("de");

    const german: Locale = readLocale("de");

    expect(screen.getByTestId("receiving-history-loss")).toHaveTextContent(
      String(german[RECEIVING_HISTORY_COPY.lostTelemetry]),
    );
  });
});

describe("the pieces", () => {
  test("the newest first, by when each ended", () => {
    expect(
      getReceivingHistoryItems(BUSY_WEEK).map(
        (item: { kind: string }): string => {
          return item.kind;
        },
      ),
    ).toEqual(["loss", "outage"]);
  });

  test("a stretch's place on the strip is a share of the week, never thinner than can be seen", () => {
    expect(placeOnStrip(BUSY_WEEK, at(-7 * DAY), at(-3.5 * DAY))).toEqual({
      start: "0%",
      width: "50%",
    });
    expect(placeOnStrip(BUSY_WEEK, at(-MINUTE), NOW)).toEqual({
      start: `${Math.min(((7 * DAY - MINUTE) / (7 * DAY)) * 100, 99.6)}%`,
      width: "0.4%",
    });
    // Before the week: its part inside the week.
    expect(placeOnStrip(BUSY_WEEK, at(-9 * DAY), at(-6 * DAY))?.start).toBe(
      "0%",
    );
    expect(placeOnStrip(BUSY_WEEK, at(-9 * DAY), at(-8 * DAY))).toBe(null);
  });
});

describe("in every language the Admin Dashboard speaks", () => {
  const sentences: Array<string> = [
    RECEIVING_HISTORY_COPY.title,
    RECEIVING_HISTORY_COPY.description,
    RECEIVING_HISTORY_COPY.guide,
    RECEIVING_HISTORY_COPY.none,
    RECEIVING_HISTORY_COPY.notChecked,
    RECEIVING_HISTORY_COPY.noRecord,
    RECEIVING_HISTORY_COPY.recordSince,
    RECEIVING_HISTORY_COPY.loadError,
    RECEIVING_HISTORY_COPY.loadFailed,
    RECEIVING_HISTORY_COPY.notReceiving,
    RECEIVING_HISTORY_COPY.lostTelemetry,
    RECEIVING_HISTORY_COPY.range,
    RECEIVING_HISTORY_COPY.ongoing,
    RECEIVING_HISTORY_COPY.now,
    RECEIVING_HISTORY_COPY.batches.other,
    `${RECEIVING_HISTORY_COPY.batches.other}_one`,
    RECEIVING_HISTORY_COPY.more.other,
    `${RECEIVING_HISTORY_COPY.more.other}_one`,
    RECEIVING_HISTORY_COPY.notReceivingCause,
    RECEIVING_HISTORY_COPY.unknownCause,
    ...Object.values(RECEIVING_HISTORY_COPY.causes),
    RECEIVING_HISTORY_COPY.lostQueues,
  ];

  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s has every word, with its placeholders",
    (language: string) => {
      const locale: Locale = readLocale(language);
      const english: Locale = readLocale("en");

      for (const key of sentences) {
        expect({ language, key, has: typeof locale[key] }).toEqual({
          language,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[key])).sort()).toEqual(
          getTemplatePlaceholders(String(english[key])).sort(),
        );
      }
    },
  );
});
