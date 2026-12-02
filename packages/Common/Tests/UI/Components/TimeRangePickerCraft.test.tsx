import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import TimeRangePickerDropdown from "../../../UI/Components/Date/TimeRangePickerDropdown";
import {
  ParsedRelativeTimeRange,
  canStepTimeRangeForward,
  parseRelativeTimeRangeShorthand,
  stepTimeRangeWindow,
} from "../../../UI/Components/Date/TimeRangeShorthand";

const FIXED_NOW: Date = new Date("2026-06-15T12:00:00.000Z");

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("TimeRangeShorthand pure helpers", () => {
  test("maps exact shorthand durations to rolling TimeRange presets", () => {
    expect(parseRelativeTimeRangeShorthand("15m", { now: FIXED_NOW })).toEqual({
      value: { range: TimeRange.PAST_FIFTEEN_MINS },
      matchedPreset: TimeRange.PAST_FIFTEEN_MINS,
    });

    expect(
      parseRelativeTimeRangeShorthand("now-2h", { now: FIXED_NOW }),
    ).toEqual({
      value: { range: TimeRange.PAST_TWO_HOURS },
      matchedPreset: TimeRange.PAST_TWO_HOURS,
    });

    expect(
      parseRelativeTimeRangeShorthand("last 1d", { now: FIXED_NOW }),
    ).toEqual({
      value: { range: TimeRange.PAST_ONE_DAY },
      matchedPreset: TimeRange.PAST_ONE_DAY,
    });

    expect(parseRelativeTimeRangeShorthand("2w", { now: FIXED_NOW })).toEqual({
      value: { range: TimeRange.PAST_TWO_WEEKS },
      matchedPreset: TimeRange.PAST_TWO_WEEKS,
    });

    expect(parseRelativeTimeRangeShorthand("1mo", { now: FIXED_NOW })).toEqual({
      value: { range: TimeRange.PAST_ONE_MONTH },
      matchedPreset: TimeRange.PAST_ONE_MONTH,
    });
  });

  test("resolves arbitrary relative durations (45m, 6h, 3d, 90s) to custom windows ending at now", () => {
    const fortyFiveMins: ParsedRelativeTimeRange | null =
      parseRelativeTimeRangeShorthand("45m", {
        now: FIXED_NOW,
      });
    expect(fortyFiveMins?.matchedPreset).toBeNull();
    expect(fortyFiveMins?.value.range).toBe(TimeRange.CUSTOM);
    expect(fortyFiveMins?.value.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T11:15:00.000Z",
    );
    expect(fortyFiveMins?.value.startAndEndDate?.endValue.toISOString()).toBe(
      FIXED_NOW.toISOString(),
    );

    const sixHours: ParsedRelativeTimeRange | null =
      parseRelativeTimeRangeShorthand("6h", { now: FIXED_NOW });
    expect(sixHours?.value.range).toBe(TimeRange.CUSTOM);
    expect(sixHours?.value.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T06:00:00.000Z",
    );

    const threeDays: ParsedRelativeTimeRange | null =
      parseRelativeTimeRangeShorthand("past 3d", {
        now: FIXED_NOW,
      });
    expect(threeDays?.value.range).toBe(TimeRange.CUSTOM);
    expect(threeDays?.value.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-12T12:00:00.000Z",
    );

    const ninetySeconds: ParsedRelativeTimeRange | null =
      parseRelativeTimeRangeShorthand("-90s", {
        now: FIXED_NOW,
      });
    expect(ninetySeconds?.value.range).toBe(TimeRange.CUSTOM);
    expect(ninetySeconds?.value.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T11:58:30.000Z",
    );
  });

  test("rejects invalid, zero, or overly large shorthands", () => {
    expect(parseRelativeTimeRangeShorthand("", { now: FIXED_NOW })).toBeNull();
    expect(
      parseRelativeTimeRangeShorthand("hello", { now: FIXED_NOW }),
    ).toBeNull();
    expect(
      parseRelativeTimeRangeShorthand("0m", { now: FIXED_NOW }),
    ).toBeNull();
    expect(
      parseRelativeTimeRangeShorthand("500d", { now: FIXED_NOW }),
    ).toBeNull();
    expect(
      parseRelativeTimeRangeShorthand("24mo", { now: FIXED_NOW }),
    ).toBeNull();
  });

  test("pans windows backward and forward by one width and clamps forward pan at now", () => {
    const windowValue: RangeStartAndEndDateTime = {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        new Date("2026-06-15T09:00:00.000Z"),
        new Date("2026-06-15T10:00:00.000Z"),
      ),
    };

    expect(canStepTimeRangeForward(windowValue, FIXED_NOW)).toBe(true);
    expect(
      canStepTimeRangeForward({ range: TimeRange.PAST_ONE_HOUR }, FIXED_NOW),
    ).toBe(false);

    const backward: RangeStartAndEndDateTime = stepTimeRangeWindow(
      windowValue,
      "backward",
      FIXED_NOW,
    );
    expect(backward.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T08:00:00.000Z",
    );
    expect(backward.startAndEndDate?.endValue.toISOString()).toBe(
      "2026-06-15T09:00:00.000Z",
    );

    const forward: RangeStartAndEndDateTime = stepTimeRangeWindow(
      windowValue,
      "forward",
      FIXED_NOW,
    );
    expect(forward.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T10:00:00.000Z",
    );
    expect(forward.startAndEndDate?.endValue.toISOString()).toBe(
      "2026-06-15T11:00:00.000Z",
    );

    // Near now: stepping forward clamps to FIXED_NOW while keeping the 1h width.
    const nearNow: RangeStartAndEndDateTime = {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        new Date("2026-06-15T10:40:00.000Z"),
        new Date("2026-06-15T11:40:00.000Z"),
      ),
    };
    const clampedForward: RangeStartAndEndDateTime = stepTimeRangeWindow(
      nearNow,
      "forward",
      FIXED_NOW,
    );
    expect(clampedForward.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T11:00:00.000Z",
    );
    expect(clampedForward.startAndEndDate?.endValue.toISOString()).toBe(
      FIXED_NOW.toISOString(),
    );
  });
});

describe("TimeRangePickerDropdown quick input, default range & step buttons", () => {
  test("parses shorthand relative input on Enter and supports preset filtering with arrow keys", () => {
    jest.useFakeTimers().setSystemTime(FIXED_NOW);
    const onChange: Mock = jest.fn();

    render(
      <TimeRangePickerDropdown
        value={{ range: TimeRange.PAST_ONE_HOUR }}
        onChange={onChange}
        dropdownWidthInPx={288}
        dataTestIdPrefix="craft-time-range"
      />,
    );

    fireEvent.click(screen.getByTestId("craft-time-range-button"));

    const input: HTMLElement = screen.getByTestId(
      "craft-time-range-quick-input",
    );

    // Non-preset shorthand "6h" shows a quick-apply action and applies on Enter.
    fireEvent.change(input, { target: { value: "6h" } });
    expect(
      screen.getByTestId("craft-time-range-quick-apply"),
    ).toHaveTextContent("Apply “6h”");

    fireEvent.keyDown(input, { key: "Enter" });
    expect(onChange).toHaveBeenCalledTimes(1);
    const applied: RangeStartAndEndDateTime = onChange.mock
      .calls[0]![0] as RangeStartAndEndDateTime;
    expect(applied.range).toBe(TimeRange.CUSTOM);
    expect(applied.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T06:00:00.000Z",
    );

    // Reopen and use preset shorthand "15m" -> maps directly to rolling preset.
    fireEvent.click(screen.getByTestId("craft-time-range-button"));
    const reopenedInput: HTMLElement = screen.getByTestId(
      "craft-time-range-quick-input",
    );
    fireEvent.change(reopenedInput, { target: { value: "15m" } });
    fireEvent.keyDown(reopenedInput, { key: "Enter" });
    expect(onChange).toHaveBeenLastCalledWith({
      range: TimeRange.PAST_FIFTEEN_MINS,
    });

    // Reopen, filter by label ("days"), navigate with ArrowDown, and pick on Enter.
    fireEvent.click(screen.getByTestId("craft-time-range-button"));
    const filterInput: HTMLElement = screen.getByTestId(
      "craft-time-range-quick-input",
    );
    fireEvent.change(filterInput, { target: { value: "day" } });
    fireEvent.keyDown(filterInput, { key: "ArrowDown" });
    fireEvent.keyDown(filterInput, { key: "Enter" });

    expect(onChange).toHaveBeenLastCalledWith({
      range: TimeRange.PAST_TWO_DAYS,
    });
  });

  test("renders Default (...) choice first and supports backward/forward step panning", () => {
    jest.useFakeTimers().setSystemTime(FIXED_NOW);
    const onChange: Mock = jest.fn();
    const onDefaultSelect: Mock = jest.fn();

    const { rerender } = render(
      <TimeRangePickerDropdown
        value={{ range: TimeRange.PAST_ONE_HOUR }}
        onChange={onChange}
        dropdownWidthInPx={288}
        dataTestIdPrefix="dash-time-range"
        defaultRange={TimeRange.PAST_ONE_DAY}
        isOnDefaultRange={false}
        onDefaultRangeSelect={onDefaultSelect}
        showStepButtons={true}
      />,
    );

    const prevButton: HTMLElement = screen.getByTestId(
      "dash-time-range-step-backward",
    );
    const nextButton: HTMLElement = screen.getByTestId(
      "dash-time-range-step-forward",
    );

    // Rolling preset ends at now, so stepping forward is locked while stepping backward works.
    expect(nextButton).toBeDisabled();
    expect(prevButton).not.toBeDisabled();

    fireEvent.click(prevButton);
    expect(onChange).toHaveBeenCalledTimes(1);
    const pannedBack: RangeStartAndEndDateTime = onChange.mock
      .calls[0]![0] as RangeStartAndEndDateTime;
    expect(pannedBack.range).toBe(TimeRange.CUSTOM);
    expect(pannedBack.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T10:00:00.000Z",
    );
    expect(pannedBack.startAndEndDate?.endValue.toISOString()).toBe(
      "2026-06-15T11:00:00.000Z",
    );

    // Once viewing a past custom window, stepping forward becomes enabled and steps toward now.
    rerender(
      <TimeRangePickerDropdown
        value={pannedBack}
        onChange={onChange}
        dropdownWidthInPx={288}
        dataTestIdPrefix="dash-time-range"
        defaultRange={TimeRange.PAST_ONE_DAY}
        isOnDefaultRange={false}
        onDefaultRangeSelect={onDefaultSelect}
        showStepButtons={true}
      />,
    );

    expect(
      screen.getByTestId("dash-time-range-step-forward"),
    ).not.toBeDisabled();
    fireEvent.click(screen.getByTestId("dash-time-range-step-forward"));
    const pannedForward: RangeStartAndEndDateTime = onChange.mock
      .calls[1]![0] as RangeStartAndEndDateTime;
    expect(pannedForward.startAndEndDate?.startValue.toISOString()).toBe(
      "2026-06-15T11:00:00.000Z",
    );
    expect(pannedForward.startAndEndDate?.endValue.toISOString()).toBe(
      FIXED_NOW.toISOString(),
    );

    // Default (...) option appears first in the radiogroup and calls onDefaultRangeSelect.
    fireEvent.click(screen.getByTestId("dash-time-range-button"));
    const defaultOption: HTMLElement = screen.getByTestId(
      "dash-time-range-default-option",
    );
    expect(defaultOption).toHaveTextContent("Default (Past 1 Day)");
    fireEvent.click(defaultOption);
    expect(onDefaultSelect).toHaveBeenCalledTimes(1);
  });

  test("marks every option in the radiogroup as a radio with accurate aria-checked and shows all presets without an internal scrollbar", () => {
    const { rerender } = render(
      <TimeRangePickerDropdown
        value={{ range: TimeRange.PAST_ONE_DAY }}
        onChange={jest.fn()}
        dataTestIdPrefix="aria-time-range"
        dropdownWidthInPx={320}
        defaultRange={TimeRange.PAST_ONE_DAY}
        isOnDefaultRange={true}
        onDefaultRangeSelect={jest.fn()}
      />,
    );

    fireEvent.click(screen.getByTestId("aria-time-range-button"));

    const dropdown: HTMLElement = screen.getByTestId(
      "aria-time-range-dropdown",
    );
    expect(dropdown).toHaveClass("w-80");

    const group: HTMLElement = screen.getByRole("radiogroup", {
      name: "Time range",
    });
    expect(group.className).not.toContain("max-h-64");

    const radios: Array<HTMLElement> = within(group).getAllByRole("radio");
    expect(radios).toHaveLength(14);
    expect(radios[0]).toHaveTextContent("Default (Past 1 Day)");
    expect(radios[0]).toHaveAttribute("aria-checked", "true");
    expect(
      within(group).getByRole("radio", { name: "Past 1 Day" }),
    ).toHaveAttribute("aria-checked", "false");
    expect(
      within(group).getByRole("radio", { name: "Custom Range..." }),
    ).toHaveAttribute("aria-checked", "false");

    // Once the viewer explicitly picks a preset, that preset is checked instead of Default.
    rerender(
      <TimeRangePickerDropdown
        value={{ range: TimeRange.PAST_TWO_DAYS }}
        onChange={jest.fn()}
        dataTestIdPrefix="aria-time-range"
        dropdownWidthInPx={320}
        defaultRange={TimeRange.PAST_ONE_DAY}
        isOnDefaultRange={false}
        onDefaultRangeSelect={jest.fn()}
      />,
    );

    expect(
      within(group).getByRole("radio", { name: "Default (Past 1 Day)" }),
    ).toHaveAttribute("aria-checked", "false");
    expect(
      within(group).getByRole("radio", { name: "Past 2 Days" }),
    ).toHaveAttribute("aria-checked", "true");
  });
});
