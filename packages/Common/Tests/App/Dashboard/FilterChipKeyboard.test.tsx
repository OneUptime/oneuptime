import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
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
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import FilterChipDateRange from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDateRange";
import FilterChipDropdown from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdown";
import {
  FilterChipDropdownOption,
  FilterOperator,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import FilterChipValueInput from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipValueInput";
import IconProp from "../../../Types/Icon/IconProp";
import { loadDateTimePickerModule } from "../../../UI/Components/Input/LazyDateTimePicker";
import Modal from "../../../UI/Components/Modal/Modal";
import { openDropdown } from "../../DropdownPicks";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A FILTER OPENED WITH THE KEYBOARD IS LEFT WITH IT (#22133).
 *
 * The filter chips above a list drew their popover in place and closed it on
 * a click beside it, and on nothing else: Escape did nothing, and Tab went on
 * to the next chip with the popover still open over the rows. Drawn on the
 * layer every other menu is drawn on (LayeredPopover), the three kinds - a
 * list, a date and a typed value - close on Escape and as Tab leaves them,
 * with the focus back on the chip. Escape changes nothing: what was picked
 * stays picked, and what was only typed is not applied.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

// What the chips told the bar they hold now, in order.
let told: Array<string> = [];

beforeAll(async (): Promise<void> => {
  await loadDateTimePickerModule();
});

beforeEach((): void => {
  told = [];
});

afterEach((): void => {
  cleanup();
});

// The chips as a bar draws them: what they hold is the bar's.
function OwnerChip(): ReactElement {
  const [owners, setOwners] = useState<Array<string>>(["ada"]);

  return (
    <FilterChipDropdown
      label="Owner"
      emptyIcon={IconProp.User}
      options={[
        { value: "ada", label: "Ada Lovelace" },
        { value: "bo", label: "Bo Chen" },
      ]}
      isMultiSelect={true}
      value={owners}
      onChange={(next: string | Array<string> | null): void => {
        told.push(`Owner: ${String(next)}`);
        setOwners(next as Array<string>);
      }}
      operator="is"
      onOperatorChange={(next: FilterOperator): void => {
        told.push(`Owner operator: ${next}`);
      }}
    />
  );
}

function StatusChip(): ReactElement {
  const [status, setStatus] = useState<string | null>(null);

  return (
    <FilterChipDropdown
      label="Status"
      options={[
        { value: "open", label: "Open" },
        { value: "closed", label: "Closed" },
      ]}
      value={status}
      onChange={(next: string | Array<string> | null): void => {
        told.push(`Status: ${String(next)}`);
        setStatus(next as string | null);
      }}
    />
  );
}

function LastSeenChip(props: { operator?: FilterOperator }): ReactElement {
  const [values, setValues] = useState<Array<string>>([]);
  const [operator, setOperator] = useState<FilterOperator>(
    props.operator || "is",
  );

  return (
    <FilterChipDateRange
      label="Last Seen"
      values={values}
      operator={operator}
      onChange={(next: Array<string>, nextOperator: FilterOperator): void => {
        told.push(`Last Seen: ${nextOperator} ${next.join()}`);
        setValues(next);
        setOperator(nextOperator);
      }}
    />
  );
}

function TicketChip(): ReactElement {
  const [values, setValues] = useState<Array<string>>(["JIRA-1"]);
  const [operator, setOperator] = useState<FilterOperator>("contains");

  return (
    <FilterChipValueInput
      label="Ticket"
      values={values}
      operator={operator}
      valueType="text"
      onChange={(next: Array<string>, nextOperator: FilterOperator): void => {
        told.push(`Ticket: ${nextOperator} ${next.join()}`);
        setValues(next);
        setOperator(nextOperator);
      }}
    />
  );
}

function chip(label: string): HTMLElement {
  return screen.getByRole("button", {
    name: (accessibleName: string): boolean => {
      return accessibleName.startsWith(label);
    },
  });
}

// The open popover of a chip, or null.
function popover(label: string): HTMLElement | null {
  return screen.queryByRole("dialog", { name: label });
}

// Opened as the keyboard does: Enter on the chip, which has the focus.
function openWithKeyboard(label: string): HTMLElement {
  act((): void => {
    chip(label).focus();
  });
  fireEvent.click(chip(label));

  const opened: HTMLElement | null = popover(label);

  expect(opened).not.toBeNull();

  return opened as HTMLElement;
}

// Escape, to what has the focus.
function pressEscape(): void {
  fireEvent.keyDown(document.activeElement || document.body, {
    key: "Escape",
    code: "Escape",
  });
}

/*
 * Tab, to what has the focus; true when the browser's own move is left to it.
 * jsdom has no Tab of its own, and one move in a popover is the browser's:
 * out of a date's field, past its year, to the button of its calendar.
 */
function pressTab(): boolean {
  const from: Element = document.activeElement || document.body;
  const isLeftToTheBrowser: boolean = fireEvent.keyDown(from, {
    key: "Tab",
    code: "Tab",
  });

  if (from.matches('input[type="date"]') && document.activeElement === from) {
    act((): void => {
      from.parentElement!.querySelector("button")!.focus();
    });
  }

  return isLeftToTheBrowser;
}

function ticketField(): HTMLInputElement {
  return within(popover("Ticket")!).getByRole("textbox") as HTMLInputElement;
}

function dateFields(): Array<HTMLInputElement> {
  return Array.from(
    popover("Last Seen")!.querySelectorAll<HTMLInputElement>(
      'input[type="date"]',
    ),
  );
}

interface ChipKind {
  kind: string;
  label: string;
  draw: () => ReactElement;
  // Where the person types in its popover.
  field: () => HTMLElement;
}

const CHIPS: Array<ChipKind> = [
  {
    kind: "a list's chip",
    label: "Owner",
    draw: (): ReactElement => {
      return <OwnerChip />;
    },
    field: (): HTMLElement => {
      return within(popover("Owner")!).getByRole("textbox");
    },
  },
  {
    kind: "a date's chip",
    label: "Last Seen",
    draw: (): ReactElement => {
      return <LastSeenChip />;
    },
    field: (): HTMLElement => {
      return dateFields()[0]!;
    },
  },
  {
    kind: "a typed value's chip",
    label: "Ticket",
    draw: (): ReactElement => {
      return <TicketChip />;
    },
    field: ticketField,
  },
];

describe.each(CHIPS)("$kind", ({ label, draw, field }: ChipKind) => {
  test("says that it opens a dialog, and what it opens is one, named by its filter", () => {
    render(draw());

    expect(chip(label)).toHaveAttribute("aria-haspopup", "dialog");
    expect(chip(label)).toHaveAttribute("aria-expanded", "false");

    openWithKeyboard(label);

    expect(screen.getByRole("dialog", { name: label })).toBeInTheDocument();
    expect(chip(label)).toHaveAttribute("aria-expanded", "true");
  });

  test("Escape closes its popover, the focus is back on it, and it holds what it held", () => {
    render(draw());
    openWithKeyboard(label);
    act((): void => {
      field().focus();
    });

    pressEscape();

    expect(popover(label)).toBeNull();
    expect(chip(label)).toHaveFocus();
    expect(chip(label)).toHaveAttribute("aria-expanded", "false");
    expect(told).toEqual([]);
  });

  test("Escape on the chip itself closes its popover too", () => {
    render(draw());
    openWithKeyboard(label);
    act((): void => {
      chip(label).focus();
    });

    pressEscape();

    expect(popover(label)).toBeNull();
    expect(chip(label)).toHaveFocus();
  });

  test("in a dialog, Escape closes its popover alone; the next one is the dialog's", () => {
    const onDialogClose: MockFunction = getJestMockFunction();

    render(
      <Modal title="Add devices" onClose={onDialogClose as () => void}>
        {draw()}
      </Modal>,
    );
    openWithKeyboard(label);
    act((): void => {
      field().focus();
    });

    pressEscape();

    expect(popover(label)).toBeNull();
    expect(onDialogClose).not.toHaveBeenCalled();

    pressEscape();

    expect(onDialogClose).toHaveBeenCalledTimes(1);
  });

  test("Tab goes from it into its popover, and past the last thing there on from it, with the popover closed", () => {
    render(draw());

    const opened: HTMLElement = openWithKeyboard(label);

    act((): void => {
      chip(label).focus();
    });
    pressTab();

    expect(opened).toContainElement(document.activeElement as HTMLElement);

    let isLeftToTheBrowser: boolean = false;

    for (let press: number = 0; press < 12 && popover(label); press++) {
      isLeftToTheBrowser = pressTab();
    }

    expect(popover(label)).toBeNull();
    // The browser's own Tab moves on from the chip, to the next one.
    expect(chip(label)).toHaveFocus();
    expect(isLeftToTheBrowser).toBe(true);
    expect(told).toEqual([]);
  });
});

describe("what was picked in a list", () => {
  test("stays picked when Escape closes it", () => {
    render(<OwnerChip />);
    openWithKeyboard("Owner");
    fireEvent.click(screen.getByRole("option", { name: "Bo Chen" }));

    pressEscape();

    expect(popover("Owner")).toBeNull();
    expect(told).toEqual(["Owner: ada,bo"]);
    expect(chip("Owner")).toHaveTextContent("Ada Lovelace, Bo Chen");
  });

  test("a pick that closes the popover hands the focus back to the chip", () => {
    render(<StatusChip />);
    openWithKeyboard("Status");

    const option: HTMLElement = screen.getByRole("option", { name: "Open" });

    act((): void => {
      option.focus();
    });
    fireEvent.click(option);

    expect(told).toEqual(["Status: open"]);
    expect(popover("Status")).toBeNull();
    expect(chip("Status")).toHaveFocus();
  });

  test("the open list of its operator closes first, on an Escape of its own", () => {
    render(<OwnerChip />);

    const operator: HTMLElement = within(openWithKeyboard("Owner")).getByRole(
      "combobox",
    );

    act((): void => {
      operator.focus();
    });
    openDropdown(operator);
    expect(operator).toHaveAttribute("aria-expanded", "true");

    pressEscape();

    expect(operator).toHaveAttribute("aria-expanded", "false");
    expect(popover("Owner")).not.toBeNull();

    pressEscape();

    expect(popover("Owner")).toBeNull();
    expect(chip("Owner")).toHaveFocus();
    expect(told).toEqual([]);
  });
});

/*
 * Tab goes through a list's options, and each showed the browser's own black
 * outline there, cut off at the list's edges: nothing else on the page does.
 */
describe("where the keyboard is, in a list", () => {
  const classesOf: (element: HTMLElement) => Array<string> = (
    element: HTMLElement,
  ): Array<string> => {
    return (element.getAttribute("class") || "").split(/\s+/);
  };

  test("is shown by the product's ring, on each option and on Clear", () => {
    render(<OwnerChip />);

    const opened: HTMLElement = openWithKeyboard("Owner");
    const options: Array<HTMLElement> = within(opened).getAllByRole("option");

    expect(options).toHaveLength(2);

    for (const control of [
      ...options,
      within(opened).getByRole("button", { name: "Clear" }),
    ]) {
      expect(classesOf(control)).toEqual(
        expect.arrayContaining([
          "focus:outline-none",
          "focus-visible:ring-2",
          "focus-visible:ring-indigo-500",
        ]),
      );
    }

    // Inside the option: the list cuts off what is drawn around it.
    for (const option of options) {
      expect(classesOf(option)).toContain("focus-visible:ring-inset");
    }
  });
});

/*
 * Two buttons in a list's popover go as they are pressed. The popover is drawn
 * at the end of the page, so with the focus lost there the next Tab left the
 * page.
 */
describe("a button that goes as it is pressed", () => {
  const clearOf: (opened: HTMLElement) => HTMLElement = (
    opened: HTMLElement,
  ): HTMLElement => {
    return within(opened).getByRole("button", { name: "Clear" });
  };

  test("Clear, pressed with the keyboard, leaves the focus on the search", () => {
    render(<OwnerChip />);

    const opened: HTMLElement = openWithKeyboard("Owner");
    const clear: HTMLElement = clearOf(opened);

    act((): void => {
      clear.focus();
    });
    fireEvent.click(clear);

    expect(told).toEqual(["Owner: "]);
    expect(clear).not.toBeInTheDocument();
    expect(popover("Owner")).not.toBeNull();
    expect(within(opened).getByRole("textbox")).toHaveFocus();
  });

  test("Try again, pressed with the keyboard, does too, while the list is read once more", async () => {
    let reads: number = 0;
    const readTeams: () => Promise<
      Array<FilterChipDropdownOption>
    > = async (): Promise<Array<FilterChipDropdownOption>> => {
      reads++;

      if (reads === 1) {
        throw new Error("The server did not answer.");
      }

      return [{ value: "sre", label: "SRE" }];
    };

    render(
      <FilterChipDropdown
        label="Team"
        loadOptions={readTeams}
        value={null}
        onChange={(): void => {}}
      />,
    );

    const opened: HTMLElement = openWithKeyboard("Team");
    const tryAgain: HTMLElement = await within(opened).findByRole("button", {
      name: "Try again",
    });

    act((): void => {
      tryAgain.focus();
    });
    fireEvent.click(tryAgain);

    expect(tryAgain).not.toBeInTheDocument();
    expect(within(opened).getByRole("textbox")).toHaveFocus();
    expect(
      await within(opened).findByRole("option", { name: "SRE" }),
    ).toBeInTheDocument();
  });

  test("tapped, it does not put the focus on the search, which would call up a phone's keyboard", () => {
    render(<OwnerChip />);

    const opened: HTMLElement = openWithKeyboard("Owner");
    const clear: HTMLElement = clearOf(opened);

    act((): void => {
      clear.focus();
    });
    fireEvent.click(clear, { detail: 1 });

    expect(told).toEqual(["Owner: "]);
    expect(within(opened).getByRole("textbox")).not.toHaveFocus();
  });
});

describe("a date's calendar, opened from inside the popover", () => {
  const calendar: () => HTMLElement | null = (): HTMLElement | null => {
    return screen.queryByTestId("date-time-picker-dialog");
  };

  const calendarButton: () => HTMLElement = (): HTMLElement => {
    return screen.getByTestId("date-picker-toggle");
  };

  // With the keyboard, as the calendar takes the focus.
  const openCalendar: () => Promise<void> = async (): Promise<void> => {
    act((): void => {
      calendarButton().focus();
    });
    fireEvent.click(calendarButton());

    await waitFor((): void => {
      expect(calendar()).toContainElement(
        document.activeElement as HTMLElement,
      );
    });
  };

  test("takes the focus, and the popover it was opened from stays open", async () => {
    render(<LastSeenChip />);
    openWithKeyboard("Last Seen");

    await openCalendar();

    expect(popover("Last Seen")).not.toBeNull();
  });

  test("closes first on Escape, then the popover: each hands the focus back to what opened it", async () => {
    render(<LastSeenChip />);
    openWithKeyboard("Last Seen");
    await openCalendar();

    pressEscape();

    expect(calendar()).toBeNull();
    expect(popover("Last Seen")).not.toBeNull();
    expect(calendarButton()).toHaveFocus();

    pressEscape();

    expect(popover("Last Seen")).toBeNull();
    expect(chip("Last Seen")).toHaveFocus();
    expect(told).toEqual([]);
  });

  test("a day picked in it is the filter's, and stays when Escape closes the popover", async () => {
    render(<LastSeenChip />);
    openWithKeyboard("Last Seen");
    await openCalendar();

    const day: HTMLElement = document.activeElement as HTMLElement;

    fireEvent.mouseDown(day);
    fireEvent.click(day);

    expect(popover("Last Seen")).not.toBeNull();
    expect(told).toHaveLength(1);

    const picked: string = dateFields()[0]!.value;

    expect(picked).not.toBe("");

    pressEscape();

    expect(popover("Last Seen")).toBeNull();
    expect(told).toHaveLength(1);

    openWithKeyboard("Last Seen");

    expect(dateFields()[0]!.value).toBe(picked);
  });
});

/*
 * The one chip that keeps what is typed to itself until it is applied: with
 * Enter, with Apply, or by leaving it for the page. Escape is the way out
 * that applies nothing.
 */
describe("a typed value", () => {
  const typeInto: (text: string) => void = (text: string): void => {
    openWithKeyboard("Ticket");
    act((): void => {
      ticketField().focus();
    });
    fireEvent.change(ticketField(), { target: { value: text } });
  };

  test("typed and not applied is dropped by Escape: opened again, it shows what the list is filtered by", () => {
    render(<TicketChip />);
    typeInto("JIRA-2");

    pressEscape();

    expect(popover("Ticket")).toBeNull();
    expect(told).toEqual([]);
    expect(chip("Ticket")).toHaveTextContent("contains JIRA-1");

    openWithKeyboard("Ticket");

    expect(ticketField().value).toBe("JIRA-1");
  });

  test("is applied by Enter, once, and the focus is back on the chip", () => {
    render(<TicketChip />);
    typeInto("JIRA-2");

    fireEvent.keyDown(ticketField(), { key: "Enter", code: "Enter" });

    expect(popover("Ticket")).toBeNull();
    expect(told).toEqual(["Ticket: contains JIRA-2"]);
    expect(chip("Ticket")).toHaveFocus();
  });

  test("is applied by Apply, once, and the focus is back on the chip", () => {
    render(<TicketChip />);
    typeInto("JIRA-2");

    const apply: HTMLElement = within(popover("Ticket")!).getByRole("button", {
      name: "Apply",
    });

    act((): void => {
      apply.focus();
    });
    fireEvent.click(apply);

    expect(popover("Ticket")).toBeNull();
    expect(told).toEqual(["Ticket: contains JIRA-2"]);
    expect(chip("Ticket")).toHaveFocus();
  });

  test("is applied by a press beside it, and by Tab past the last thing in it", () => {
    render(
      <div>
        <TicketChip />
        <p>The first row</p>
      </div>,
    );
    typeInto("JIRA-2");
    fireEvent.mouseDown(screen.getByText("The first row"));
    fireEvent.click(screen.getByText("The first row"));

    expect(popover("Ticket")).toBeNull();
    expect(told).toEqual(["Ticket: contains JIRA-2"]);

    typeInto("JIRA-3");

    for (let press: number = 0; press < 12 && popover("Ticket"); press++) {
      pressTab();
    }

    expect(popover("Ticket")).toBeNull();
    expect(told).toEqual([
      "Ticket: contains JIRA-2",
      "Ticket: contains JIRA-3",
    ]);
  });
});
