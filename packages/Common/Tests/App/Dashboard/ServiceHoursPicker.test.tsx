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
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import type { Mock } from "jest-mock";
import OneUptimeDate from "../../../Types/Date";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  SimpleWorkingHours,
} from "../../../Types/OnCallDutyPolicy/WorkingHours";
import ServiceHoursPicker, {
  SERVICE_HOURS_PICKER_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ServiceHours/ServiceHoursPicker";

/*
 * WHICH HOURS COUNT FOR AN SLO OR A STATUS PAGE, AS ITS FORM ASKS (#1599).
 *
 * Around the clock is picked until somebody picks service hours, which then
 * start as Monday to Friday, 09:00 to 17:00. Days that differ are rows of
 * their own: a shop is open longer from Monday to Saturday than on Sunday.
 * Every change hands the form the hours as the record keeps them. A row
 * without a day is refused, and nothing is saved that the rows do not show.
 */

const ZONE: string = "America/Detroit";

const SHOP: Array<SimpleWorkingHours> = [
  { days: [0, 1, 2, 3, 4, 5], from: "08:00", to: "20:00" },
  { days: [6], from: "09:00", to: "19:00" },
];

type Hours = RestrictionTimes | null;
type OnChange = Mock<(value: Hours) => void>;

const hours: (rows: Array<SimpleWorkingHours>) => RestrictionTimes = (
  rows: Array<SimpleWorkingHours>,
): RestrictionTimes => {
  return WorkingHours.fromRows({ rows, timezone: ZONE });
};

const rowsOf: (value: Hours) => Array<SimpleWorkingHours> = (
  value: Hours,
): Array<SimpleWorkingHours> => {
  return WorkingHours.toRows({ hours: value, timezone: ZONE });
};

// What the picker handed on last.
const lastOf: (onChange: OnChange) => Hours = (onChange: OnChange): Hours => {
  const calls: Array<[value: Hours]> = onChange.mock.calls;

  return calls[calls.length - 1]![0];
};

// The picker as a form holds it: what it hands on is shown again.
function Held(props: {
  initial?: Hours | undefined;
  onChange: (value: Hours) => void;
  error?: string | undefined;
}): ReactElement {
  const [value, setValue] = useState<Hours>(props.initial || null);

  return (
    <>
      <ServiceHoursPicker
        value={value}
        timezone={ZONE}
        error={props.error}
        onChange={(next: Hours): void => {
          setValue(next);
          props.onChange(next);
        }}
      />
      <button
        type="button"
        onClick={(): void => {
          setValue(props.initial || null);
        }}
      >
        Reset
      </button>
    </>
  );
}

const newOnChange: () => OnChange = (): OnChange => {
  return jest.fn<(value: Hours) => void>();
};

const choice: (name: string) => HTMLElement = (name: string): HTMLElement => {
  return screen.getByRole("radio", { name: name });
};

const row: (index: number) => HTMLElement = (index: number): HTMLElement => {
  return screen.getByTestId(`${SERVICE_HOURS_PICKER_TEST_ID}-${index}`);
};

// The rows as they are on the page: the days pressed, and the two times.
const shownRows: () => Array<SimpleWorkingHours> =
  (): Array<SimpleWorkingHours> => {
    const rows: Array<SimpleWorkingHours> = [];

    for (
      let index: number = 0;
      screen.queryByTestId(`${SERVICE_HOURS_PICKER_TEST_ID}-${index}`);
      index++
    ) {
      const time: (which: string) => string = (which: string): string => {
        return within(row(index)).getByLabelText<HTMLInputElement>(which).value;
      };

      rows.push({
        days: [0, 1, 2, 3, 4, 5, 6].filter((day: number): boolean => {
          return (
            within(row(index))
              .getByTestId(
                `${SERVICE_HOURS_PICKER_TEST_ID}-${index}-day-${day}`,
              )
              .getAttribute("aria-pressed") === "true"
          );
        }),
        from: time("Start Time"),
        to: time("End Time"),
      });
    }

    return rows;
  };

const press: (name: string, index?: number) => void = (
  name: string,
  index?: number,
): void => {
  const inside: HTMLElement = index === undefined ? document.body : row(index);
  fireEvent.click(within(inside).getByRole("button", { name: name }));
};

let clock: { mockRestore: () => void } | null = null;

beforeEach(() => {
  clock = jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
});

afterEach(() => {
  clock?.mockRestore();
  cleanup();
});

describe("the choice", () => {
  test("is around the clock until service hours are picked, and shows no hours", () => {
    const onChange: OnChange = newOnChange();
    render(<Held onChange={onChange} />);

    expect(choice("Around the clock")).toBeChecked();
    expect(choice("Only during service hours")).not.toBeChecked();
    expect(shownRows()).toEqual([]);
    expect(screen.queryByRole("button", { name: "Add More Hours" })).toBeNull();
    // Showing it changes nothing.
    expect(onChange).not.toHaveBeenCalled();
  });

  test("picking service hours fills in an office's, and says that alerts go on", () => {
    const onChange: OnChange = newOnChange();
    render(<Held onChange={onChange} />);

    expect(choice("Only during service hours")).toHaveAccessibleDescription(
      "Nothing outside them counts, good or bad. Checks, incidents and alerts go on around the clock.",
    );
    fireEvent.click(choice("Only during service hours"));

    const office: Array<SimpleWorkingHours> = [
      { days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" },
    ];
    expect(shownRows()).toEqual(office);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(rowsOf(lastOf(onChange))).toEqual(office);
  });

  test("going back to around the clock removes the hours, and they are still there to come back to", () => {
    const onChange: OnChange = newOnChange();
    render(<Held initial={hours(SHOP)} onChange={onChange} />);

    expect(choice("Only during service hours")).toBeChecked();
    fireEvent.click(choice("Around the clock"));
    expect(lastOf(onChange)).toBeNull();
    expect(shownRows()).toEqual([]);

    fireEvent.click(choice("Only during service hours"));
    expect(shownRows()).toEqual(SHOP);
    expect(rowsOf(lastOf(onChange))).toEqual(SHOP);
  });
});

describe("the hours", () => {
  test("a shop's are two rows, and showing them changes nothing", () => {
    const onChange: OnChange = newOnChange();
    render(<Held initial={hours(SHOP)} onChange={onChange} />);

    expect(shownRows()).toEqual(SHOP);
    expect(onChange).not.toHaveBeenCalled();
  });

  test("more hours start with the days that have none, at the same times", () => {
    const onChange: OnChange = newOnChange();
    render(<Held onChange={onChange} />);
    fireEvent.click(choice("Only during service hours"));

    press("Add More Hours");
    expect(shownRows()).toEqual([
      { days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" },
      { days: [5, 6], from: "09:00", to: "17:00" },
    ]);

    fireEvent.change(within(row(1)).getByLabelText("Start Time"), {
      target: { value: "10:00" },
    });
    expect(rowsOf(lastOf(onChange))).toEqual([
      { days: [0, 1, 2, 3, 4], from: "09:00", to: "17:00" },
      { days: [5, 6], from: "10:00", to: "17:00" },
    ]);

    // Every day has hours: a second time on the same days, for an afternoon.
    press("Add More Hours");
    expect(shownRows()[2]).toEqual({
      days: [5, 6],
      from: "10:00",
      to: "17:00",
    });
  });

  test("a row can be removed while there is another", () => {
    const onChange: OnChange = newOnChange();
    render(<Held initial={hours(SHOP)} onChange={onChange} />);

    press("Remove These Hours", 0);
    expect(shownRows()).toEqual([SHOP[1]]);
    expect(rowsOf(lastOf(onChange))).toEqual([SHOP[1]]);
    expect(
      screen.queryByRole("button", { name: "Remove These Hours" }),
    ).toBeNull();
  });

  test("hours that end when or before they begin end the next day, and say so", () => {
    const onChange: OnChange = newOnChange();
    render(
      <Held
        initial={hours([
          { days: [4], from: "22:00", to: "02:00" },
          { days: [5], from: "00:00", to: "00:00" },
          { days: [0], from: "09:00", to: "17:00" },
        ])}
        onChange={onChange}
      />,
    );

    const saysSo: Array<boolean> = shownRows().map(
      (_row: SimpleWorkingHours, index: number): boolean => {
        return Boolean(within(row(index)).queryByText("Ends the next day"));
      },
    );
    expect(
      shownRows().map((shown: SimpleWorkingHours, index: number): string => {
        return `${shown.from}-${shown.to} ${saysSo[index]}`;
      }),
    ).toEqual(["09:00-17:00 false", "22:00-02:00 true", "00:00-00:00 true"]);
  });

  test("a row without a day hands on no hours, and is the one that says so", () => {
    const onChange: OnChange = newOnChange();
    render(
      <Held
        initial={hours(SHOP)}
        onChange={onChange}
        error="Pick at least one day."
      />,
    );
    expect(screen.queryByText("Pick at least one day.")).toBeNull();

    press("Sunday", 1);
    // Not the shop's weekdays alone, which would drop the row it shows.
    expect(rowsOf(lastOf(onChange))).toEqual([]);
    expect(shownRows()).toEqual([
      SHOP[0],
      { days: [], from: "09:00", to: "19:00" },
    ]);
    expect(within(row(0)).queryByText("Pick at least one day.")).toBeNull();
    expect(
      within(row(1)).getByText("Pick at least one day."),
    ).toBeInTheDocument();

    press("Sunday", 1);
    expect(rowsOf(lastOf(onChange))).toEqual(SHOP);
  });

  test("hours that change outside of it are shown", () => {
    render(<Held initial={hours(SHOP)} onChange={newOnChange()} />);

    press("Every day", 0);
    expect(shownRows()[0]!.days).toHaveLength(7);

    fireEvent.click(screen.getByRole("button", { name: "Reset" }));
    expect(shownRows()).toEqual(SHOP);
  });

  test("two rows with the same hours stay two while they are edited", () => {
    render(<Held initial={hours(SHOP)} onChange={newOnChange()} />);

    fireEvent.change(within(row(1)).getByLabelText("Start Time"), {
      target: { value: "08:00" },
    });
    fireEvent.change(within(row(1)).getByLabelText("End Time"), {
      target: { value: "20:00" },
    });
    expect(shownRows()).toEqual([
      SHOP[0],
      { days: [6], from: "08:00", to: "20:00" },
    ]);
  });
});
