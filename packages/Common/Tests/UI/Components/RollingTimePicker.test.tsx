import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import { ROLLING_TIME_LABELS } from "../../../Types/RollingTime/RollingTimeLabels";
import RollingTimePicker from "../../../UI/Components/RollingTimePicker/RollingTimePicker";
import {
  chooseDropdownOption,
  getShownDropdownValue,
  readDropdownOptions,
} from "../../DropdownPicks";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocale,
  readDashboardLocaleAsDrawn,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * A MONITOR'S ROLLING WINDOW, IN THE READER'S LANGUAGE (#22195).
 *
 * The picker made its options of the enum's values. The windows that a time
 * range names as well were translated, and the others were not: a German
 * reader chose between "Letzte 5 Minuten", "Past 10 Minutes" and "Letzte 15
 * Minuten".
 */

const WINDOWS: ReadonlyArray<RollingTime> = Object.values(RollingTime);

describe("the names of the rolling windows", () => {
  test("every window has one, in English the value a monitor stores", () => {
    expect(Object.keys(ROLLING_TIME_LABELS).sort()).toEqual(
      [...WINDOWS].sort(),
    );

    for (const window of WINDOWS) {
      expect(ROLLING_TIME_LABELS[window]).toBe(window);
    }
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "%s words them all, no two alike",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      expect(
        WINDOWS.filter((window: RollingTime): boolean => {
          return !isWordedInDashboardLocale(
            ROLLING_TIME_LABELS[window],
            language,
          );
        }),
      ).toEqual([]);
      expect(
        new Set<string | undefined>(
          WINDOWS.map((window: RollingTime): string | undefined => {
            return words[ROLLING_TIME_LABELS[window]];
          }),
        ).size,
      ).toBe(WINDOWS.length);
    },
  );
});

describe("the picker for a German reader", () => {
  beforeAll(async () => {
    await i18next.use(initReactI18next).init({
      lng: "de",
      fallbackLng: "en",
      keySeparator: false,
      nsSeparator: false,
      interpolation: { escapeValue: false },
      resources: {
        en: { translation: readDashboardLocale("en") },
        de: { translation: readDashboardLocaleAsDrawn("de") },
      },
    });
  });

  afterEach(() => {
    cleanup();
  });

  test("shows and lists every window in German, and gives back the stored value", async () => {
    const onChange: jest.Mock = jest.fn();

    await act(async () => {
      render(
        <RollingTimePicker
          value={RollingTime.Past10Minutes}
          onChange={onChange as (value: RollingTime) => void}
        />,
      );
    });

    const picker: HTMLElement = screen.getByRole("combobox");
    const words: Record<string, string> = readDashboardLocaleAsDrawn("de");

    expect(withoutIsolateMarks(getShownDropdownValue(picker) || "")).toBe(
      words["Past 10 Minutes"],
    );

    const offered: Array<string> =
      readDropdownOptions(picker).map(withoutIsolateMarks);

    expect(offered).toEqual(
      WINDOWS.map((window: RollingTime): string | undefined => {
        return words[window];
      }),
    );
    expect(offered.join("\n")).not.toMatch(/Past|Hours|Days/);

    chooseDropdownOption(picker, WINDOWS.indexOf(RollingTime.Past12Hours));

    expect(onChange).toHaveBeenCalledWith(RollingTime.Past12Hours);
  });
});
