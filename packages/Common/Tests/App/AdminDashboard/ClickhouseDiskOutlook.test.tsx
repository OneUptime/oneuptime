import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { JSONObject } from "../../../Types/JSON";
import OneUptimeDate from "../../../Types/Date";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * ONEUPTIME HEALTH > CLICKHOUSE: WHEN EACH DISK FILLS (#12799).
 *
 * GET /admin/health/clickhouse-capacity gives each disk its forecast and
 * its last 30 days where they were read (AdminHealthProbes,
 * ClickhouseDiskForecasts). The page draws them under the disk's bar - the
 * line, and the sentence that says when it fills or where its retention
 * holds it - and a disk with neither as it always was.
 */

jest.setTimeout(60000);

const mockApiGet: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return err instanceof Error ? err.message : String(err);
      },
    },
  };
});

import ClickhouseCapacity from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ClickhouseCapacity";

const LOCALES_DIR: string = path.join(
  __dirname,
  "../../../../App/FeatureSet/AdminDashboard/src/Locales",
);

const GB: number = 1000 * 1000 * 1000;
const DAY: number = 24 * 60 * 60 * 1000;
const NOW: number = Date.parse("2026-12-04T12:00:00.000Z");
const FULL_AT: string = new Date(NOW + 5 * DAY).toISOString();

const CAPACITY: JSONObject = {
  connected: true,
  dataSizeInBytes: 900 * GB,
  diskTotalInBytes: 1500 * GB,
  diskFreeInBytes: 540 * GB,
  diskByNode: [
    // Filling: 40 GB a day with 200 GB free.
    {
      shardNum: 1,
      host: "ch-1",
      diskName: "default",
      totalInBytes: 1000 * GB,
      freeInBytes: 200 * GB,
      forecast: {
        state: "days",
        days: 5,
        perDay: 40 * GB,
        basis: "partitions",
        fullAt: FULL_AT,
      },
      trend: [
        { time: NOW - 2 * DAY, value: 720 * GB, limit: 1000 * GB },
        { time: NOW - DAY, value: 760 * GB, limit: 1000 * GB },
        { time: NOW, value: 800 * GB, limit: 1000 * GB },
      ],
    },
    // Held where its retention keeps it.
    {
      shardNum: 2,
      host: "ch-2",
      diskName: "default",
      totalInBytes: 300 * GB,
      freeInBytes: 140 * GB,
      forecast: {
        state: "not-growing",
        perDay: null,
        basis: "partitions",
        settlesAt: 165 * GB,
      },
      trend: [],
    },
    // A server from before #12799, or one whose forecast was not read.
    {
      shardNum: 3,
      host: "ch-3",
      diskName: "default",
      totalInBytes: 200 * GB,
      freeInBytes: 200 * GB,
    },
  ],
  localTableSizesByShard: [],
};

async function drawInEnglish(): Promise<void> {
  const instance: i18n = createInstance();

  await instance.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: {
        translation: JSON.parse(
          fs.readFileSync(path.join(LOCALES_DIR, "en.json"), "utf8"),
        ),
      },
    },
    interpolation: { escapeValue: false },
  });

  render(
    <I18nextProvider i18n={instance}>
      <ClickhouseCapacity />
    </I18nextProvider>,
  );
}

beforeEach(() => {
  mockApiGet.mockReset();
  mockApiGet.mockResolvedValue({ data: CAPACITY });
});

afterEach(() => {
  cleanup();
});

describe("ClickHouse's disks, each with when it fills", () => {
  test("a disk filling says when, beside its last 30 days", async () => {
    await drawInEnglish();

    const outlooks: Array<HTMLElement> = await screen.findAllByTestId(
      "clickhouse-disk-outlook",
    );

    // ch-3 has neither, so draws no outlook.
    expect(outlooks).toHaveLength(2);

    const filling: HTMLElement = outlooks[0]!;

    expect(
      withoutIsolateMarks(
        within(filling).getByTestId("clickhouse-disk-forecast").textContent ||
          "",
      ),
    ).toBe(
      `At 40\u00A0GB a day, it fills in about 5\u00A0days, around ${OneUptimeDate.getDateAsLocalDayMonthYearString(FULL_AT)}.`,
    );
    expect(
      withoutIsolateMarks(
        within(filling).getByRole("img").getAttribute("aria-label") || "",
      ),
    ).toBe("Last 30\u00A0days: from 72% to 80% of its limit.");
  });

  test("a disk its retention holds says where telemetry leaves it, with no line before its samples", async () => {
    await drawInEnglish();

    const held: HTMLElement = (
      await screen.findAllByTestId("clickhouse-disk-outlook")
    )[1]!;

    expect(
      withoutIsolateMarks(
        within(held).getByTestId("clickhouse-disk-forecast").textContent || "",
      ),
    ).toBe(
      "Telemetry stops growing at its retention. The disk then holds about 165\u00A0GB of 300\u00A0GB, if nothing else on it grows.",
    );
    expect(within(held).queryByTestId("capacity-trend")).toBeNull();
  });
});
