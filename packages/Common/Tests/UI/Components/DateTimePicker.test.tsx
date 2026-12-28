import Input, { InputType } from "../../../UI/Components/Input/Input";
import { loadDateTimePickerModule } from "../../../UI/Components/Input/LazyDateTimePicker";
import Modal from "../../../UI/Components/Modal/Modal";
import OneUptimeDate from "../../../Types/Date";
import {
  ENGLISH_DATE_LANGUAGE,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import Timezone from "../../../Types/Timezone";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement, useState } from "react";
import { I18nextProvider } from "react-i18next";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * DIRECT KEYBOARD TYPING, PASTE, AND CUSTOM 5/15-MINUTE CALENDAR PICKER
 * (issue #11796).
 *
 * Previously, every app shell stretched ::-webkit-calendar-picker-indicator
 * across the entire date/datetime input, forcing every click to open the
 * browser's native calendar grid and 60-row minute column instead of letting
 * the user type directly into the input.
 *
 * Now:
 *   - No app shell overlays ::-webkit-calendar-picker-indicator over the input.
 *   - Input hides the native WebKit indicator via .oneuptime-date-input so
 *     clicking the text area focuses segments for direct keyboard typing.
 *   - Pasting ISO, slash, or written dates parses cleanly in the user's zone.
 *   - A dedicated calendar button (or Alt+ArrowDown / F4) opens OneUptime's
 *     DateTimePickerPopover on the TooltipLayer with a 15-minute default
 *     minute column (00, 15, 30, 45) and one-click 5m / 1m toggles.
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);
const DASHBOARD_LOCALES: string = path.resolve(
  REPOSITORY_ROOT,
  "packages/App/FeatureSet/Dashboard/src/Locales",
);

const TEST_ID: string = "scheduled-at";
// 2026-11-13 09:30 UTC == 2026-11-13 15:00 in Asia/Kolkata.
const SEED_ISO: string = "2026-11-13T09:30:00.000Z";
const FIXED_NOW: Date = new Date("2026-11-13T05:45:52.000Z");

const APP_SHELL_FILES: ReadonlyArray<string> = [
  "packages/App/FeatureSet/APIReference/views/partials/styles.ejs",
  "packages/App/FeatureSet/Accounts/views/index.ejs",
  "packages/App/FeatureSet/AdminDashboard/views/index.ejs",
  "packages/App/FeatureSet/Dashboard/views/index.ejs",
  "packages/App/FeatureSet/PublicDashboard/views/index.ejs",
  "packages/App/FeatureSet/StatusPage/views/index.ejs",
  "packages/Common/Views/Partials/Head.ejs",
  "rust/crates/ou-home/templates/head-basic.html.j2",
  "rust/crates/ou-auth/src/confirmation_page.html",
  "rust/crates/ou-auth/src/message_page.html",
];

function readLocale(code: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(DASHBOARD_LOCALES, `${code}.json`), "utf8"),
  ) as Record<string, string>;
}

const i18nInstances: Record<string, i18n> = {};

beforeAll(async (): Promise<void> => {
  for (const code of ["en", "de", "fa"]) {
    const instance: i18n = createInstance();
    await instance.init({
      lng: code,
      resources: { [code]: { translation: readLocale(code) } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    i18nInstances[code] = instance;
  }
});

beforeEach((): void => {
  OneUptimeDate.setUserTimezone(Timezone.UTC);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
  jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(new Date(FIXED_NOW));
  jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
});

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
});

function field(): HTMLInputElement {
  return screen.getByTestId<HTMLInputElement>(TEST_ID);
}

function toggleButton(): HTMLButtonElement {
  return screen.getByTestId<HTMLButtonElement>(`${TEST_ID}-picker-toggle`);
}

function dialog(): HTMLElement {
  return screen.getByTestId(`${TEST_ID}-picker-dialog`);
}

describe("app shells and CSS do not block direct keyboard typing", () => {
  test("no app shell stretches ::-webkit-calendar-picker-indicator over the input", () => {
    for (const relativePath of APP_SHELL_FILES) {
      const content: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, relativePath),
        "utf8",
      );

      expect({
        file: relativePath,
        hasOverlayHack: content.includes("::-webkit-calendar-picker-indicator"),
      }).toEqual({
        file: relativePath,
        hasOverlayHack: false,
      });
    }
  });

  test("DateInput.css and DateTimePicker.css hide WebKit indicator, handle Firefox error padding, and support dark theme", () => {
    const inputCss: string = fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "packages/Common/UI/Components/Input/DateInput.css",
      ),
      "utf8",
    );
    const popoverCss: string = fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "packages/Common/UI/Components/Input/DateTimePicker.css",
      ),
      "utf8",
    );

    expect(inputCss).toContain(
      "input.oneuptime-date-input::-webkit-calendar-picker-indicator",
    );
    expect(inputCss).toContain("display: none");
    expect(inputCss).toContain(
      "input.oneuptime-date-input.oneuptime-date-input-has-picker.oneuptime-date-input-has-error",
    );
    expect(inputCss).toContain("html.dark .oneuptime-date-picker-trigger");
    expect(popoverCss).toContain("html.dark .oneuptime-dtp-popover");
  });

  test("lazy-loads the date/time picker popover and paste parser on first date input mount", async () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());

    await waitFor((): void => {
      expect(dialog()).toBeInTheDocument();
    });

    // Ensure the lazy module is loaded before synchronous suites below run.
    await loadDateTimePickerModule();
  });
});

describe("direct typing and smart paste in Input", () => {
  test("marks date and datetime-local inputs with oneuptime-date-input and keeps direct typing working", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    expect(field()).toHaveClass("oneuptime-date-input");
    expect(field()).toHaveAttribute("type", "datetime-local");
    expect(field().value).toBe("2026-11-13T09:30");

    fireEvent.change(field(), { target: { value: "2026-12-01T14:45" } });

    expect(onChange).toHaveBeenCalledWith("2026-12-01T14:45:00.000Z");
    expect(field().value).toBe("2026-12-01T14:45");
  });

  test("pasting formatted date-time strings sets the value in the user timezone", () => {
    OneUptimeDate.setUserTimezone(Timezone.AsiaKolkata);
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "2026-11-13 11:15";
        },
      },
    });

    expect(field().value).toBe("2026-11-13T11:15");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T05:45:00.000Z");

    // Pasting a UTC timestamp converts into Kolkata wall-clock.
    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "2026-11-14T00:00:00Z";
        },
      },
    });

    expect(field().value).toBe("2026-11-14T05:30");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-14T00:00:00.000Z");

    // Pasting human-readable text works too.
    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "Nov 20, 2026, 2:30 PM";
        },
      },
    });

    expect(field().value).toBe("2026-11-20T14:30");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-20T09:00:00.000Z");
  });

  test("pasting a value with seconds strips seconds unless showSecondsForDateTime is enabled", () => {
    const onMinuteChange: MockFunction = getJestMockFunction();
    const { rerender } = render(
      <Input
        type={InputType.DATETIME_LOCAL}
        onChange={onMinuteChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "2026-11-13T09:30:45";
        },
      },
    });

    expect(field().value).toBe("2026-11-13T09:30");
    expect(onMinuteChange).toHaveBeenCalledWith("2026-11-13T09:30:00.000Z");

    const onSecondChange: MockFunction = getJestMockFunction();
    rerender(
      <Input
        type={InputType.DATETIME_LOCAL}
        showSecondsForDateTime={true}
        onChange={onSecondChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "2026-11-13T09:30:45";
        },
      },
    });

    expect(field().value).toMatch(/^2026-11-13T09:30:45(\.000)?$/);
    expect(onSecondChange).toHaveBeenCalledWith("2026-11-13T09:30:45.000Z");
  });

  test("pasting a date into a DATE input works and ignores invalid text", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATE}
        value="2026-11-13T00:00:00.000Z"
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "not a valid date";
        },
      },
    });
    expect(onChange).not.toHaveBeenCalled();
    expect(field().value).toBe("2026-11-13");

    fireEvent.paste(field(), {
      clipboardData: {
        getData: (): string => {
          return "12/25/2026";
        },
      },
    });
    expect(field().value).toBe("2026-12-25");
    expect(onChange).toHaveBeenCalledTimes(1);
  });
});

describe("calendar trigger button and keyboard shortcuts", () => {
  test("renders accessible trigger button and opens/closes the popover on click", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        dataTestId={TEST_ID}
      />,
    );

    const trigger: HTMLButtonElement = toggleButton();
    expect(trigger).toHaveAttribute("aria-label", "Open date and time picker");
    expect(trigger).toHaveAttribute("aria-haspopup", "dialog");
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(trigger);

    expect(trigger).toHaveAttribute("aria-expanded", "true");
    expect(dialog()).toBeInTheDocument();
    expect(trigger.getAttribute("aria-controls")).toBe(dialog().id);

    // Clicking the trigger again closes the popover.
    fireEvent.click(trigger);
    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();
  });

  test("opens on Alt+ArrowDown or F4 from inside the input and closes on Escape", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.keyDown(field(), { key: "ArrowDown", altKey: true });
    expect(dialog()).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();

    fireEvent.keyDown(field(), { key: "F4" });
    expect(dialog()).toBeInTheDocument();
  });

  test("does not render the picker trigger when disabled or readOnly", () => {
    const { rerender } = render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        disabled={true}
        dataTestId={TEST_ID}
      />,
    );
    expect(screen.queryByTestId(`${TEST_ID}-picker-toggle`)).toBeNull();

    rerender(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        readOnly={true}
        dataTestId={TEST_ID}
      />,
    );
    expect(screen.queryByTestId(`${TEST_ID}-picker-toggle`)).toBeNull();
  });

  test("reserves space for both the calendar trigger and error icon when error is set", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        error="Start date is required."
        dataTestId={TEST_ID}
      />,
    );

    expect(field()).toHaveClass("pr-16");
    expect(toggleButton()).toHaveClass("right-9");
  });
});

describe("DateTimePickerPopover calendar grid and month/year navigation", () => {
  test("selects a date from the calendar grid while preserving the selected time", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-day-2026-11-20`));

    expect(field().value).toBe("2026-11-20T09:30");
    expect(onChange).toHaveBeenCalledWith("2026-11-20T09:30:00.000Z");
    // Stays open on datetime-local so user can also adjust time.
    expect(dialog()).toBeInTheDocument();
  });

  test("auto-closes on day pick for DATE-only inputs", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATE}
        value="2026-11-13T00:00:00.000Z"
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    expect(toggleButton()).toHaveAttribute("aria-label", "Open date picker");
    fireEvent.click(toggleButton());

    // Date-only popover omits the time pane.
    expect(screen.queryByTestId(`${TEST_ID}-picker-hours-column`)).toBeNull();
    expect(screen.queryByTestId(`${TEST_ID}-picker-minutes-column`)).toBeNull();

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-day-2026-11-25`));

    expect(field().value).toBe("2026-11-25");
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();
  });

  test("navigates months and supports the month/year quick-jump grid", () => {
    render(
      <Input
        type={InputType.DATE}
        value="2026-11-13T00:00:00.000Z"
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());

    // Next month: November -> December 2026, then January 2027.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-next-month`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`),
    ).toHaveTextContent("December 2026");

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-next-month`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`),
    ).toHaveTextContent("January 2027");

    // Open month/year selector grid and step back one year to 2026, pick March.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-grid`),
    ).toBeInTheDocument();
    expect(screen.getByTestId(`${TEST_ID}-picker-prev-month`)).toHaveAttribute(
      "aria-label",
      "Previous year",
    );
    expect(screen.getByTestId(`${TEST_ID}-picker-next-month`)).toHaveAttribute(
      "aria-label",
      "Next year",
    );

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-prev-month`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`),
    ).toHaveTextContent("2026");

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-month-2`)); // March
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`),
    ).toHaveTextContent("March 2026");
  });

  test("supports keyboard arrow and PageDown navigation across calendar days", () => {
    render(
      <Input
        type={InputType.DATE}
        value="2026-11-13T00:00:00.000Z"
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    const nov13: HTMLElement = screen.getByTestId(
      `${TEST_ID}-picker-day-2026-11-13`,
    );

    // ArrowRight moves roving tabIndex from Nov 13 to Nov 14.
    fireEvent.keyDown(nov13, { key: "ArrowRight" });
    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-14`),
    ).toHaveAttribute("tabindex", "0");

    // PageDown moves from November 2026 to December 2026.
    fireEvent.keyDown(screen.getByTestId(`${TEST_ID}-picker-day-2026-11-14`), {
      key: "PageDown",
    });
    expect(
      screen.getByTestId(`${TEST_ID}-picker-month-year-toggle`),
    ).toHaveTextContent("December 2026");
  });
});

describe("5-minute and 15-minute time selector and clock formats", () => {
  test("defaults to 15-minute increments (00, 15, 30, 45) and switches cleanly to 5m and 1m", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());

    const minutesColumn: HTMLElement = screen.getByTestId(
      `${TEST_ID}-picker-minutes-column`,
    );

    // Default: 15-minute increments -> exactly 4 buttons (00, 15, 30, 45).
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-15`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(minutesColumn)
        .getAllByRole("option")
        .map((el: HTMLElement): string => {
          return el.textContent || "";
        }),
    ).toEqual(["00", "15", "30", "45"]);

    // Switch to 5-minute increments -> 12 buttons.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-minute-step-5`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-5`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(minutesColumn)
        .getAllByRole("option")
        .map((el: HTMLElement): string => {
          return el.textContent || "";
        }),
    ).toEqual([
      "00",
      "05",
      "10",
      "15",
      "20",
      "25",
      "30",
      "35",
      "40",
      "45",
      "50",
      "55",
    ]);

    // Switch to 1-minute increments -> all 60 buttons.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-minute-step-1`));
    expect(within(minutesColumn).getAllByRole("option")).toHaveLength(60);
  });

  test("picks hour and minute in 24-hour mode and emits timezone-resolved ISO", () => {
    OneUptimeDate.setUserTimezone(Timezone.AsiaKolkata);
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value="2026-11-13T05:45:00.000Z" // 11:15 in Kolkata
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());

    expect(screen.queryByTestId(`${TEST_ID}-picker-period-group`)).toBeNull();
    expect(
      within(screen.getByTestId(`${TEST_ID}-picker-hours-column`)).getAllByRole(
        "option",
      ),
    ).toHaveLength(24);

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-hour-16`));
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-minute-45`));

    expect(field().value).toBe("2026-11-13T16:45");
    // 16:45 in Kolkata (+05:30) is 11:15 UTC.
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T11:15:00.000Z");
  });

  test("respects 12-hour clock format with no leading zero and working AM/PM toggle", () => {
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(true);
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value="2026-11-13T09:15:00.000Z"
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());

    const hourLabels: Array<string> = within(
      screen.getByTestId(`${TEST_ID}-picker-hours-column`),
    )
      .getAllByRole("option")
      .map((el: HTMLElement): string => {
        return el.textContent || "";
      });

    expect(hourLabels).toEqual([
      "12",
      "1",
      "2",
      "3",
      "4",
      "5",
      "6",
      "7",
      "8",
      "9",
      "10",
      "11",
    ]);

    expect(screen.getByTestId(`${TEST_ID}-picker-period-am`)).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // Switch AM -> PM (09:15 -> 21:15).
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-period-pm`));
    expect(field().value).toBe("2026-11-13T21:15");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T21:15:00.000Z");

    // Pick 12 PM -> 12:15.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-hour-12`));
    expect(field().value).toBe("2026-11-13T12:15");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T12:15:00.000Z");

    // Switch PM -> AM (12 AM -> 00:15).
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-period-am`));
    expect(field().value).toBe("2026-11-13T00:15");
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T00:15:00.000Z");
  });

  test("shows seconds column only when showSecondsForDateTime is true", () => {
    const onChange: MockFunction = getJestMockFunction();
    const { rerender } = render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    expect(screen.queryByTestId(`${TEST_ID}-picker-seconds-column`)).toBeNull();

    rerender(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        showSecondsForDateTime={true}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    expect(
      screen.getByTestId(`${TEST_ID}-picker-seconds-column`),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-second-27`));
    expect(field().value).toMatch(/^2026-11-13T09:30:27(\.000)?$/);
    expect(onChange).toHaveBeenLastCalledWith("2026-11-13T09:30:27.000Z");
  });

  test("selecting an hour on an empty input initializes date to today in the user timezone", () => {
    const onChange: MockFunction = getJestMockFunction();

    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        onChange={onChange}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-hour-14`));

    expect(field().value).toBe("2026-11-13T14:00");
    expect(onChange).toHaveBeenCalledWith("2026-11-13T14:00:00.000Z");
  });
});

describe("footer actions and live sync with direct typing", () => {
  test("Now sets current time to the minute, Clear clears, and Done closes", () => {
    const Controlled: () => ReactElement = (): ReactElement => {
      const [val, setVal] = useState<string>("");
      return (
        <Input
          type={InputType.DATETIME_LOCAL}
          value={val}
          onChange={setVal}
          dataTestId={TEST_ID}
        />
      );
    };

    render(<Controlled />);

    fireEvent.click(toggleButton());
    // Clear button is hidden while empty.
    expect(screen.queryByTestId(`${TEST_ID}-picker-clear-button`)).toBeNull();

    // Now fills 2026-11-13T05:45 (drops the :52 seconds from FIXED_NOW).
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-now-button`));
    expect(field().value).toBe("2026-11-13T05:45");
    expect(screen.getByTestId(`${TEST_ID}-picker-preview`)).toHaveTextContent(
      "05:45",
    );

    // Clear resets to empty.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-clear-button`));
    expect(field().value).toBe("");
    expect(screen.queryByTestId(`${TEST_ID}-picker-clear-button`)).toBeNull();

    // Done closes the popover.
    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-done-button`));
    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();
  });

  test("typing directly into the input updates the open popover highlight live", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-13`),
    ).toHaveAttribute("aria-pressed", "true");

    fireEvent.change(field(), { target: { value: "2026-11-22T15:45" } });

    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-22`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId(`${TEST_ID}-picker-hour-15`)).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId(`${TEST_ID}-picker-minute-45`)).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});

describe("internationalization and right-to-left rendering", () => {
  test("renders translated labels and Monday-first calendar in German", () => {
    setDateDisplayLanguage("de");

    render(
      <I18nextProvider i18n={i18nInstances["de"]!}>
        <Input
          type={InputType.DATETIME_LOCAL}
          value={SEED_ISO}
          dataTestId={TEST_ID}
        />
      </I18nextProvider>,
    );

    expect(toggleButton()).toHaveAttribute(
      "aria-label",
      "Datums- und Uhrzeitauswahl öffnen",
    );

    fireEvent.click(toggleButton());

    // First column header is Monday in German.
    const columnHeaders: Array<HTMLElement> =
      within(dialog()).getAllByRole("columnheader");
    expect(columnHeaders[0]).toHaveAttribute("aria-label", "Montag");

    // Translated footer actions.
    expect(
      screen.getByTestId(`${TEST_ID}-picker-now-button`),
    ).toHaveTextContent(readLocale("de")["Now"]!);
    expect(
      screen.getByTestId(`${TEST_ID}-picker-done-button`),
    ).toHaveTextContent(readLocale("de")["Done"]!);
  });

  test("renders Persian digits and keeps hours before minutes left-to-right in Persian", () => {
    setDateDisplayLanguage("fa");

    render(
      <I18nextProvider i18n={i18nInstances["fa"]!}>
        <Input
          type={InputType.DATETIME_LOCAL}
          value={SEED_ISO}
          dataTestId={TEST_ID}
        />
      </I18nextProvider>,
    );

    expect(toggleButton()).toHaveAttribute(
      "aria-label",
      "باز کردن انتخابگر تاریخ و زمان",
    );

    fireEvent.click(toggleButton());

    // Day 13 renders in Persian digits.
    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-13`),
    ).toHaveTextContent("۱۳");

    // Minute 15 renders in Persian digits.
    expect(screen.getByTestId(`${TEST_ID}-picker-minute-15`)).toHaveTextContent(
      "۱۵",
    );

    // Hours column sits inside a dir="ltr" container so hours stay before minutes.
    const hoursColumn: HTMLElement = screen.getByTestId(
      `${TEST_ID}-picker-hours-column`,
    );
    expect(hoursColumn.closest('[dir="ltr"]')).not.toBeNull();

    // In RTL, ArrowLeft advances visually left (+1 day) and ArrowRight moves visually right (-1 day).
    const nov13: HTMLElement = screen.getByTestId(
      `${TEST_ID}-picker-day-2026-11-13`,
    );
    fireEvent.keyDown(nov13, { key: "ArrowLeft" });
    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-14`),
    ).toHaveAttribute("tabindex", "0");

    fireEvent.keyDown(screen.getByTestId(`${TEST_ID}-picker-day-2026-11-14`), {
      key: "ArrowRight",
    });
    expect(
      screen.getByTestId(`${TEST_ID}-picker-day-2026-11-13`),
    ).toHaveAttribute("tabindex", "0");
  });

  test("AdminDashboard and PublicDashboard locales include all date/time picker keys", () => {
    const requiredKeys: Array<string> = [
      "{{count}}m",
      "Open date picker",
      "Open date and time picker",
      "Previous year",
      "Next year",
      "Every 15 minutes",
      "Every 5 minutes",
      "Every minute",
      "Select date and time",
      "Now",
      "Today",
      "Clear",
      "Done",
    ];

    for (const featureSet of ["AdminDashboard", "PublicDashboard"]) {
      const enLocale: Record<string, string> = JSON.parse(
        fs.readFileSync(
          path.join(
            REPOSITORY_ROOT,
            `packages/App/FeatureSet/${featureSet}/src/Locales/en.json`,
          ),
          "utf8",
        ),
      ) as Record<string, string>;

      for (const key of requiredKeys) {
        expect(enLocale[key]).toBeDefined();
      }
    }
  });
});

describe("keyboard focus inside modals, rapid typing sync, minute auto-step, and trigger styling", () => {
  test("Alt+ArrowDown opens inside a Modal, focuses the calendar, and Escape closes only the popover and restores input focus", async () => {
    const onModalClose: MockFunction = getJestMockFunction();

    render(
      <Modal title="Schedule maintenance" onClose={onModalClose}>
        <Input
          type={InputType.DATETIME_LOCAL}
          value={SEED_ISO}
          dataTestId={TEST_ID}
        />
      </Modal>,
    );

    field().focus();
    fireEvent.keyDown(field(), { key: "ArrowDown", altKey: true });

    expect(dialog()).toBeInTheDocument();

    // Active calendar day button receives focus inside the portalled popover.
    await waitFor((): void => {
      expect(document.activeElement).toBe(
        screen.getByTestId(`${TEST_ID}-picker-day-2026-11-13`),
      );
    });

    // Escape closes the popover without closing the Modal and returns focus to the input.
    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();
    expect(onModalClose).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field());
  });

  test("clicking Done or picking a date-only day returns focus to the trigger button and avoids bg-white/bg-indigo-50 clash", () => {
    render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value={SEED_ISO}
        error="Required"
        dataTestId={TEST_ID}
      />,
    );

    expect(field()).toHaveClass("oneuptime-date-input-has-picker");
    expect(field()).toHaveClass("oneuptime-date-input-has-error");
    expect(toggleButton()).toHaveClass("bg-white");
    expect(toggleButton()).not.toHaveClass(
      "oneuptime-date-picker-trigger-open",
    );

    fireEvent.click(toggleButton());

    expect(toggleButton()).toHaveClass("oneuptime-date-picker-trigger-open");
    expect(toggleButton()).toHaveClass("bg-indigo-50");
    expect(toggleButton()).not.toHaveClass("bg-white");

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-done-button`));
    expect(screen.queryByTestId(`${TEST_ID}-picker-dialog`)).toBeNull();
    expect(document.activeElement).toBe(toggleButton());
  });

  test("synchronously keeps input.value in step during rapid controlled direct typing", () => {
    const ControlledForm: () => ReactElement = (): ReactElement => {
      const [val, setVal] = useState<string>(SEED_ISO);
      return (
        <Input
          type={InputType.DATETIME_LOCAL}
          value={val}
          onChange={setVal}
          dataTestId={TEST_ID}
        />
      );
    };

    render(<ControlledForm />);

    // Simulate rapid segment-by-segment browser changes (1 -> 12 -> 25 -> 2027).
    fireEvent.change(field(), { target: { value: "2026-01-13T09:30" } });
    expect(field().value).toBe("2026-01-13T09:30");

    fireEvent.change(field(), { target: { value: "2026-12-13T09:30" } });
    expect(field().value).toBe("2026-12-13T09:30");

    fireEvent.change(field(), { target: { value: "2026-12-25T09:30" } });
    expect(field().value).toBe("2026-12-25T09:30");

    fireEvent.change(field(), { target: { value: "2027-12-25T09:30" } });
    expect(field().value).toBe("2027-12-25T09:30");
  });

  test("auto-selects 5m or 1m minute step when opening on an existing non-15m value or clicking Now", () => {
    const { rerender } = render(
      <Input
        type={InputType.DATETIME_LOCAL}
        value="2026-11-13T09:25:00.000Z"
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-5`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId(`${TEST_ID}-picker-minute-25`)).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Close and re-open on an exact 1-minute value (:07).
    fireEvent.click(toggleButton());
    rerender(
      <Input
        type={InputType.DATETIME_LOCAL}
        value="2026-11-13T09:07:00.000Z"
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-1`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId(`${TEST_ID}-picker-minute-7`)).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Close and test clicking Now at 05:47 switches from 15m to 1m step automatically.
    fireEvent.click(toggleButton());
    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2026-11-13T05:47:12.000Z"));
    rerender(
      <Input
        type={InputType.DATETIME_LOCAL}
        value="2026-11-13T09:30:00.000Z"
        dataTestId={TEST_ID}
      />,
    );

    fireEvent.click(toggleButton());
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-15`),
    ).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByTestId(`${TEST_ID}-picker-now-button`));
    expect(
      screen.getByTestId(`${TEST_ID}-picker-minute-step-1`),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByTestId(`${TEST_ID}-picker-minute-47`)).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});
