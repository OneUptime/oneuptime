/** @timezone UTC */

import PlannedWindowFact, {
  ComponentProps as PlannedWindowFactProps,
  MaintenanceWindowProgress,
  getMaintenanceWindowProgress,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/PlannedWindowFact";
import { SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Utils/ScheduledMaintenanceTiming";
import "@testing-library/jest-dom";
import { act, cleanup, render, screen } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OneUptimeDate from "../../../Types/Date";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import Timezone from "../../../Types/Timezone";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * When a maintenance event is planned for, as a fact of its header (#22021).
 * It was a card of three tiles under the header - Starts, Ends, Duration -
 * which said again when the event started and ended, though its states say
 * when it really did. The plan is one line now, with how long it is, and
 * while the event is under way a bar of how much of it has gone by.
 */

const START: Date = new Date("2026-10-15T10:00:00.000Z");
const END: Date = new Date("2026-10-15T12:00:00.000Z");

const at: (time: string) => Date = (time: string): Date => {
  return new Date(`2026-10-15T${time}:00.000Z`);
};

const draw: (
  props?: Partial<PlannedWindowFactProps>,
  instance?: i18n,
) => void = (
  props?: Partial<PlannedWindowFactProps>,
  instance?: i18n,
): void => {
  const fact: React.ReactElement = (
    <PlannedWindowFact
      startsAt={START}
      endsAt={END}
      now={at("11:00")}
      {...props}
    />
  );

  render(
    instance ? <I18nextProvider i18n={instance}>{fact}</I18nextProvider> : fact,
  );
};

const planned: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId("scheduled-maintenance-planned-window");
};

const times: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId("scheduled-maintenance-planned-window-times");
};

const progress: () => HTMLElement | null = (): HTMLElement | null => {
  return screen.queryByTestId("scheduled-maintenance-window-progress");
};

const left: () => HTMLElement | null = (): HTMLElement | null => {
  return screen.queryByTestId("scheduled-maintenance-window-progress-left");
};

const fill: () => HTMLElement = (): HTMLElement => {
  return screen.getByTestId("scheduled-maintenance-window-progress-fill");
};

beforeEach(() => {
  jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
  OneUptimeDate.setUserTimezone("Europe/Paris" as Timezone);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(null);
  jest.restoreAllMocks();
});

describe("how much of a planned window has gone by", () => {
  type Expected = Pick<
    MaintenanceWindowProgress,
    "percent" | "tone" | "elapsedMs" | "remainingMs"
  >;

  const MINUTE: number = 60 * 1000;

  test.each([
    [
      "at its start",
      "10:00",
      { percent: 0, tone: "normal", elapsedMs: 0, remainingMs: 120 * MINUTE },
    ],
    [
      "before its start, for an event started early",
      "09:30",
      { percent: 0, tone: "normal", elapsedMs: 0, remainingMs: 120 * MINUTE },
    ],
    [
      "half way",
      "11:00",
      {
        percent: 50,
        tone: "normal",
        elapsedMs: 60 * MINUTE,
        remainingMs: 60 * MINUTE,
      },
    ],
    [
      "from 80% on, nearly over",
      "11:36",
      {
        percent: 80,
        tone: "near-end",
        elapsedMs: 96 * MINUTE,
        remainingMs: 24 * MINUTE,
      },
    ],
    [
      "to the minute it is planned to end",
      "12:00",
      {
        percent: 100,
        tone: "near-end",
        elapsedMs: 120 * MINUTE,
        remainingMs: 0,
      },
    ],
    [
      "past it",
      "12:30",
      {
        percent: 100,
        tone: "overrunning",
        elapsedMs: 150 * MINUTE,
        remainingMs: 0,
      },
    ],
  ] as Array<[string, string, Expected]>)(
    "%s",
    (_when: string, now: string, expected: Expected) => {
      expect(
        getMaintenanceWindowProgress({
          startsAt: START,
          endsAt: END,
          now: at(now),
        }),
      ).toEqual({ plannedMs: 120 * MINUTE, ...expected });
    },
  );

  test.each([
    ["ends before it starts", END, START],
    ["has no length", START, START],
  ])(
    "a window that %s has nothing to measure",
    (_problem: string, startsAt: Date, endsAt: Date) => {
      expect(
        getMaintenanceWindowProgress({ startsAt, endsAt, now: at("11:00") }),
      ).toBeNull();
    },
  );
});

describe("a window that is not under way", () => {
  test("is from when to when on the reader's clock, with its zone said once, and how long that is", () => {
    draw();

    expect(times()).toHaveTextContent("Oct 15, 12:00 – 14:00 CEST");
    expect(planned()).toHaveTextContent(/CEST2 hours$/);
    expect(progress()).toBeNull();
    expect(screen.queryByRole("progressbar")).toBeNull();
  });

  test("over a night, each end says its day", () => {
    draw({ endsAt: new Date("2026-10-16T02:00:00.000Z") });

    expect(times()).toHaveTextContent("Oct 15, 12:00 – Oct 16, 04:00 CEST");
    expect(planned()).toHaveTextContent(/16 hours$/);
  });

  // An event of last year read today: without a year it reads as this one's.
  test.each([
    ["another year than the reader's", new Date("2027-02-01T09:00:00.000Z")],
    ["the year before the reader's", new Date("2025-02-01T09:00:00.000Z")],
  ])("in %s says the year", (_year: string, now: Date) => {
    draw({ now });

    expect(times()).toHaveTextContent("Oct 15, 2026, 12:00 – 14:00 CEST");
  });

  test("over New Year's Eve both ends say their year", () => {
    draw({
      startsAt: new Date("2026-12-31T21:00:00.000Z"),
      endsAt: new Date("2027-01-01T01:00:00.000Z"),
      now: new Date("2026-12-30T09:00:00.000Z"),
    });

    expect(times()).toHaveTextContent(
      "Dec 31, 2026, 22:00 – Jan 1, 2027, 02:00 CET",
    );
  });

  test("keeps no clock running", () => {
    jest.useFakeTimers();
    jest.setSystemTime(at("11:00"));

    draw({ now: undefined });

    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("a window that is under way", () => {
  test("says how much of it has gone by and what is left, in place of its length", () => {
    draw({ isOngoing: true });

    expect(times()).toHaveTextContent("Oct 15, 12:00 – 14:00 CEST");
    expect(progress()).toHaveAttribute("data-progress-tone", "normal");
    expect(progress()).toHaveTextContent("1 h of 2 h elapsed");
    expect(left()).toHaveTextContent("50% · 1 h remaining");
    expect(planned()).not.toHaveTextContent("2 hours");

    const bar: HTMLElement = screen.getByRole("progressbar", {
      name: "Maintenance window progress",
    });

    expect(bar).toHaveAttribute("aria-valuemin", "0");
    expect(bar).toHaveAttribute("aria-valuemax", "100");
    expect(bar).toHaveAttribute("aria-valuenow", "50");
    expect(fill()).toHaveClass("bg-indigo-500");
    expect(fill()).toHaveStyle({ width: "50%" });
  });

  test("turns amber when it is nearly over", () => {
    draw({ isOngoing: true, now: at("11:42") });

    expect(progress()).toHaveAttribute("data-progress-tone", "near-end");
    expect(left()).toHaveTextContent("85% · 18 min remaining");
    expect(left()).toHaveClass("text-amber-700");
    expect(fill()).toHaveClass("bg-amber-500");
  });

  /*
   * That it overruns, and by how much, is said beside the state in the
   * header's first line ("Overrunning by 30 minutes"): here the full red bar
   * and how long it has taken of what was planned say enough.
   */
  test("past its end is a full red bar, and does not say a second time that it overruns", () => {
    draw({ isOngoing: true, now: at("12:30") });

    expect(progress()).toHaveAttribute("data-progress-tone", "overrunning");
    expect(progress()).toHaveTextContent(/^2 h 30 min of 2 h elapsed$/);
    expect(left()).toBeNull();
    expect(planned()).not.toHaveTextContent(/overrun|remaining|%/i);
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "100",
    );
    expect(fill()).toHaveClass("bg-red-500");
    expect(fill()).toHaveStyle({ width: "100%" });
  });

  test("moves on by itself while the page is open, and stops with it", () => {
    jest.useFakeTimers();
    jest.setSystemTime(at("11:00"));

    draw({ isOngoing: true, now: undefined });

    expect(left()).toHaveTextContent("50% · 1 h remaining");

    act(() => {
      jest.setSystemTime(at("11:45"));
      jest.advanceTimersByTime(
        SCHEDULED_MAINTENANCE_TIMING_REFRESH_INTERVAL_IN_MS,
      );
    });

    expect(left()).toHaveTextContent("remaining");
    expect(progress()).toHaveAttribute("data-progress-tone", "near-end");

    cleanup();

    expect(jest.getTimerCount()).toBe(0);
  });

  test("a window with no length says its times, and draws no bar", () => {
    draw({ isOngoing: true, endsAt: START });

    expect(progress()).toBeNull();
    expect(times()).toHaveTextContent("Oct 15, 12:00 – 12:00 CEST");
  });
});

describe("in the reader's language", () => {
  // The words as they are shipped, from the Dashboard's own files.
  const instanceIn: (language: string) => Promise<i18n> = async (
    language: string,
  ): Promise<i18n> => {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      resources: {
        [language]: { translation: readDashboardLocale(language) },
      },
      keySeparator: false,
      nsSeparator: false,
    });
    setDateDisplayLanguage(language);

    return instance;
  };

  test("German: the month, the units and the words around them", async () => {
    draw({ isOngoing: true, now: at("11:42") }, await instanceIn("de"));

    expect(times()).toHaveTextContent(/^15\. Okt\., 12:00 – 14:00/);
    expect(progress()).toHaveTextContent("1 Std. 42 Min. von 2 Std. vergangen");
    expect(left()).toHaveTextContent("85% · 18 Min. verbleibend");
    expect(
      screen.getByRole("progressbar", {
        name: "Fortschritt des Wartungsfensters",
      }),
    ).toBeInTheDocument();
    // Said once in the reader's words, and never as a raw placeholder.
    expect(planned()).not.toHaveTextContent(/\{\{|elapsed|remaining/);
  });

  test("Persian: its own digits, with the percentage among them", async () => {
    draw({ isOngoing: true }, await instanceIn("fa"));

    expect(left()!.textContent).toContain("۵۰");
    expect(planned().textContent).not.toMatch(/[0-9]/);
  });
});
