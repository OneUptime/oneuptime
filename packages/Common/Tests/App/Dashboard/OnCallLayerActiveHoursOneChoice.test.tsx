import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { validateLayerConfig } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerConfigForm";
import {
  RestrictionPresetKind,
  buildRestrictionPreset,
  detectRestrictionPreset,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionPresets";
import RestrictionTimesFieldElement from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionTimesFieldElement";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import { getGlobalTranslator } from "../../../UI/Utils/TranslateTemplate";

/*
 * A LAYER'S ACTIVE HOURS ARE ONE CHOICE (#13777).
 *
 * Under Active hours, preset buttons - 24/7, Business hours, Weeknights &
 * weekends, Weekdays only - sat over three radios that set the same thing:
 * No Restrictions, Specific Times of the Day, Specific Times of the Week.
 * 24/7 picked No Restrictions; Business hours picked Specific Times of the
 * Week; a click on either changed what the other showed.
 *
 * Now they are one row of choices, drawn as the Cadence above it is: 24/7,
 * the presets, and Custom, which opens the times of the day or of the week.
 * An on-call rule's working hours, which must hold a window, keep their two
 * kinds of hours with no presets.
 *
 * The real field; nothing is stubbed.
 */

const ZONE: string = "America/New_York";

const CHOICES: Array<string> = [
  "24/7",
  "Business hours (Mon–Fri, 9:00–17:00)",
  "Weeknights & weekends",
  "Weekdays only",
  "Custom",
];

function aroundTheClock(): RestrictionTimes {
  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.None;
  restrictionTimes.dayRestrictionTimes = null;
  restrictionTimes.weeklyRestrictionTimes = [];
  return restrictionTimes;
}

function dailyNights(): RestrictionTimes {
  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  restrictionTimes.restictionType = RestrictionType.Daily;
  restrictionTimes.dayRestrictionTimes = {
    startTime: new Date("2026-09-23T22:00:00.000Z"),
    endTime: new Date("2026-09-24T06:00:00.000Z"),
  };
  restrictionTimes.weeklyRestrictionTimes = [];
  return restrictionTimes;
}

// The choices picked in the Active hours group.
function pressed(): Array<string> {
  return within(screen.getByRole("group", { name: "Active hours" }))
    .getAllByRole("button")
    .filter((button: HTMLElement): boolean => {
      return button.getAttribute("aria-pressed") === "true";
    })
    .map((button: HTMLElement): string => {
      return button.textContent || "";
    });
}

function renderHours(
  value: RestrictionTimes,
  onChange?: MockFunction,
): ReturnType<typeof render> {
  return render(
    <RestrictionTimesFieldElement
      value={value}
      timezone={ZONE}
      onChange={onChange}
    />,
  );
}

function lastEmitted(onChange: MockFunction): RestrictionTimes {
  return onChange.mock.calls[
    onChange.mock.calls.length - 1
  ]![0] as RestrictionTimes;
}

afterEach(() => {
  cleanup();
});

describe("a layer's active hours", () => {
  test("are one group of choices: 24/7, the presets and Custom", () => {
    renderHours(aroundTheClock());

    const group: HTMLElement = screen.getByRole("group", {
      name: "Active hours",
    });

    for (const choice of CHOICES) {
      expect(
        screen.getByRole("button", { name: choice }).closest("[role='group']"),
      ).toBe(group);
    }

    // Around the clock is picked, and no radio says it again.
    expect(pressed()).toEqual(["24/7"]);
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    expect(screen.queryByText("No Restrictions")).not.toBeInTheDocument();
  });

  test("a preset's hours pick the preset, with no times open under it", () => {
    renderHours(
      buildRestrictionPreset(RestrictionPresetKind.BusinessHours, ZONE),
    );

    expect(pressed()).toEqual(["Business hours (Mon–Fri, 9:00–17:00)"]);
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    expect(screen.queryByTestId("weekly-day-multiselect")).toBeNull();

    // The zone the preset's hours are in is still said.
    expect(
      screen.getByText(`These times are in the schedule's timezone: ${ZONE}.`),
    ).toBeInTheDocument();
  });

  test("hours no preset matches are Custom, open on their times", () => {
    renderHours(dailyNights());

    expect(pressed()).toEqual(["Custom"]);
    expect(screen.getAllByRole("radio")).toHaveLength(2);
    expect(
      screen.getByRole("radio", { name: "Specific Times of the Day" }),
    ).toBeChecked();
  });

  test("Custom on a preset opens its hours, changing nothing", () => {
    const onChange: MockFunction = getJestMockFunction();

    renderHours(
      buildRestrictionPreset(RestrictionPresetKind.BusinessHours, ZONE),
      onChange,
    );

    fireEvent.click(screen.getByRole("button", { name: "Custom" }));

    expect(onChange).not.toHaveBeenCalled();
    expect(pressed()).toEqual(["Custom"]);
    expect(
      screen.getByRole("radio", { name: "Specific Times of the Week" }),
    ).toBeChecked();

    // Monday to Friday on, the weekend off.
    for (const day of [0, 1, 2, 3, 4]) {
      expect(screen.getByTestId(`weekly-day-toggle-${day}`)).toHaveAttribute(
        "aria-pressed",
        "true",
      );
    }
    for (const day of [5, 6]) {
      expect(screen.getByTestId(`weekly-day-toggle-${day}`)).toHaveAttribute(
        "aria-pressed",
        "false",
      );
    }
  });

  test("Custom from 24/7 starts from business hours, to change from there", () => {
    const onChange: MockFunction = getJestMockFunction();

    renderHours(aroundTheClock(), onChange);

    fireEvent.click(screen.getByRole("button", { name: "Custom" }));

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(detectRestrictionPreset(lastEmitted(onChange), ZONE)).toBe(
      RestrictionPresetKind.BusinessHours,
    );
    expect(pressed()).toContain("Custom");
    expect(screen.getByTestId("weekly-day-multiselect")).toBeInTheDocument();
  });

  test("an edit that lands on a preset's hours keeps the times open", () => {
    const onChange: MockFunction = getJestMockFunction();

    renderHours(
      buildRestrictionPreset(RestrictionPresetKind.BusinessHours, ZONE),
      onChange,
    );

    fireEvent.click(screen.getByRole("button", { name: "Custom" }));

    // Saturday on, then off again: business hours once more.
    fireEvent.click(screen.getByTestId("weekly-day-toggle-5"));
    expect(lastEmitted(onChange).weeklyRestrictionTimes).toHaveLength(6);

    fireEvent.click(screen.getByTestId("weekly-day-toggle-5"));
    expect(detectRestrictionPreset(lastEmitted(onChange), ZONE)).toBe(
      RestrictionPresetKind.BusinessHours,
    );

    // The editor does not close under the reader's hand.
    expect(pressed()).toContain("Custom");
    expect(screen.getByTestId("weekly-day-toggle-5")).toBeInTheDocument();
  });

  test("a preset picked from Custom closes the times, and 24/7 clears them", () => {
    const onChange: MockFunction = getJestMockFunction();

    renderHours(dailyNights(), onChange);

    fireEvent.click(
      screen.getByRole("button", { name: "Weeknights & weekends" }),
    );

    expect(detectRestrictionPreset(lastEmitted(onChange), ZONE)).toBe(
      RestrictionPresetKind.WeeknightsAndWeekends,
    );
    expect(pressed()).toEqual(["Weeknights & weekends"]);
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "24/7" }));

    const none: RestrictionTimes = lastEmitted(onChange);
    expect(none.restictionType).toBe(RestrictionType.None);
    expect(pressed()).toEqual(["24/7"]);
    expect(
      screen.queryByText(
        `These times are in the schedule's timezone: ${ZONE}.`,
      ),
    ).toBeNull();
  });
});

describe("an on-call rule's working hours", () => {
  test("keep their two kinds of hours, with no presets", () => {
    render(
      <RestrictionTimesFieldElement
        value={dailyNights()}
        timezone={ZONE}
        hidesNoRestrictions={true}
      />,
    );

    expect(screen.queryByRole("group", { name: "Active hours" })).toBeNull();
    expect(screen.queryByRole("button", { name: "24/7" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Custom" })).toBeNull();
    expect(screen.getAllByRole("radio")).toHaveLength(2);
  });
});

describe("a layer's hours that cannot be saved", () => {
  function layerWith(
    restrictionTimes: RestrictionTimes,
  ): OnCallDutyPolicyScheduleLayer {
    const layer: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();
    layer.name = "Layer 1";
    layer.restrictionTimes = restrictionTimes;
    return layer;
  }

  test("say to pick 24/7, as its button is named, for around the clock", () => {
    const sameTime: RestrictionTimes = dailyNights();
    sameTime.dayRestrictionTimes = {
      startTime: new Date("2026-09-23T22:00:00.000Z"),
      endTime: new Date("2026-09-24T22:00:00.000Z"),
    };

    const noWindows: RestrictionTimes = new RestrictionTimes();
    noWindows.restictionType = RestrictionType.Weekly;
    noWindows.dayRestrictionTimes = null;
    noWindows.weeklyRestrictionTimes = [];

    for (const value of [sameTime, noWindows]) {
      const error: string | undefined = validateLayerConfig(
        layerWith(value),
        getGlobalTranslator(),
      ).restrictionTimes;

      expect(error).toContain("24/7");
      expect(error).not.toContain("No Restrictions");
    }
  });
});
