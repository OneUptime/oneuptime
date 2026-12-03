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
import React, { ReactElement, useState } from "react";
import Table, { BulkActionProps } from "../../../../UI/Components/Table/Table";
import Columns from "../../../../UI/Components/Table/Types/Columns";
import FieldType from "../../../../UI/Components/Types/FieldType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { ButtonStyleType } from "../../../../UI/Components/Button/Button";
import IconProp from "../../../../Types/Icon/IconProp";
import CheckboxElement from "../../../../UI/Components/Checkbox/Checkbox";
import { LAYERED_POPOVER_CLASS_NAME } from "../../../../UI/Components/Tooltip/LayeredPopover";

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

interface TestRow {
  _id: string;
  name: string;
  isLocked?: boolean | undefined;
}

const COLUMNS: Columns<TestRow> = [
  { title: "Name", type: FieldType.Text, key: "name" },
];

const ROWS: Array<TestRow> = [
  { _id: "1", name: "Alpha" },
  { _id: "2", name: "Beta" },
  { _id: "3", name: "Gamma" },
  { _id: "4", name: "Delta" },
  { _id: "5", name: "Epsilon" },
];

const BULK_ACTIONS: BulkActionProps<TestRow> = {
  buttons: [
    {
      title: "Archive",
      icon: IconProp.Archive,
      buttonStyleType: ButtonStyleType.NORMAL,
      onClick: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  ],
};

interface ControlledHarnessProps {
  rows?: Array<TestRow>;
  enableBulk?: boolean;
  isItemSelectable?: (item: TestRow) => boolean;
  onRowOpen?: (item: TestRow) => void;
  id?: string;
}

function ControlledTableHarness(props: ControlledHarnessProps): ReactElement {
  const rows: Array<TestRow> = props.rows || ROWS;
  const [selected, setSelected] = useState<Array<TestRow>>([]);

  return (
    <Table<TestRow>
      id={props.id || "power-user-table"}
      data={rows}
      columns={COLUMNS}
      currentPageNumber={1}
      totalItemsCount={rows.length}
      itemsOnPage={10}
      error=""
      isLoading={false}
      singularLabel="Monitor"
      pluralLabel="Monitors"
      sortOrder={SortOrder.Ascending}
      sortBy={null}
      onSortChanged={() => {}}
      onNavigateToPage={() => {}}
      matchBulkSelectedItemByField="_id"
      bulkActions={props.enableBulk !== false ? BULK_ACTIONS : undefined}
      bulkSelectedItems={selected}
      bulkItemToString={(item: TestRow): string => {
        return item.name;
      }}
      isItemSelectable={props.isItemSelectable}
      onBulkSelectedItemAdded={(item: TestRow) => {
        setSelected((current: Array<TestRow>) => {
          return current.some((existing: TestRow): boolean => {
            return existing._id === item._id;
          })
            ? current
            : [...current, item];
        });
      }}
      onBulkSelectedItemRemoved={(item: TestRow) => {
        setSelected((current: Array<TestRow>) => {
          return current.filter((existing: TestRow): boolean => {
            return existing._id !== item._id;
          });
        });
      }}
      onBulkClearAllItems={() => {
        setSelected([]);
      }}
      getRowProps={
        props.onRowOpen
          ? (item: TestRow): React.HTMLAttributes<HTMLElement> => {
              return {
                onClick: (): void => {
                  props.onRowOpen?.(item);
                },
              };
            }
          : undefined
      }
    />
  );
}

afterEach(() => {
  cleanup();
});

describe("Checkbox shiftKey and onClick forwarding", () => {
  test("forwards optional onClick with shiftKey without changing onChange arity", () => {
    const shiftStates: Array<boolean> = [];
    const onChange: Mock = jest.fn();

    render(
      <CheckboxElement
        ariaLabel="Select Alpha"
        value={false}
        onClick={(event: React.MouseEvent<HTMLInputElement>) => {
          shiftStates.push(event.shiftKey);
        }}
        onChange={onChange}
      />,
    );

    const checkbox: HTMLElement = screen.getByLabelText("Select Alpha");

    fireEvent.click(checkbox, { shiftKey: true });

    expect(shiftStates).toEqual([true]);
    expect(onChange).toHaveBeenCalledWith(true, undefined);
  });
});

describe("Table Shift+Click range selection & Escape clear", () => {
  test("Shift+Click selects a forward range, backward range, and unchecks a range", () => {
    render(<ControlledTableHarness />);

    const alpha: HTMLInputElement = screen.getByLabelText(
      "Select Alpha",
    ) as HTMLInputElement;
    const beta: HTMLInputElement = screen.getByLabelText(
      "Select Beta",
    ) as HTMLInputElement;
    const gamma: HTMLInputElement = screen.getByLabelText(
      "Select Gamma",
    ) as HTMLInputElement;
    const delta: HTMLInputElement = screen.getByLabelText(
      "Select Delta",
    ) as HTMLInputElement;
    const epsilon: HTMLInputElement = screen.getByLabelText(
      "Select Epsilon",
    ) as HTMLInputElement;

    // Anchor at row 0 (Alpha), then Shift+Click row 3 (Delta) -> 0..3 selected.
    fireEvent.click(alpha);
    expect(alpha.checked).toBe(true);

    fireEvent.click(delta, { shiftKey: true });
    expect(alpha.checked).toBe(true);
    expect(beta.checked).toBe(true);
    expect(gamma.checked).toBe(true);
    expect(delta.checked).toBe(true);
    expect(epsilon.checked).toBe(false);

    // Uncheck Delta (anchor=3), then Shift+Click Beta (row 1) -> unchecks 1..3.
    fireEvent.click(delta);
    expect(delta.checked).toBe(false);

    fireEvent.click(beta, { shiftKey: true });
    expect(alpha.checked).toBe(true);
    expect(beta.checked).toBe(false);
    expect(gamma.checked).toBe(false);
    expect(delta.checked).toBe(false);

    // Backward selection: click Epsilon (anchor=4), Shift+Click Gamma (row 2) -> selects 2..4.
    fireEvent.click(epsilon);
    fireEvent.click(gamma, { shiftKey: true });
    expect(gamma.checked).toBe(true);
    expect(delta.checked).toBe(true);
    expect(epsilon.checked).toBe(true);
  });

  test("Shift+Click skips unselectable locked rows inside the range", () => {
    const lockedRows: Array<TestRow> = [
      { _id: "1", name: "Alpha", isLocked: false },
      { _id: "2", name: "Beta", isLocked: true },
      { _id: "3", name: "Gamma", isLocked: false },
    ];

    render(
      <ControlledTableHarness
        rows={lockedRows}
        isItemSelectable={(item: TestRow): boolean => {
          return !item.isLocked;
        }}
      />,
    );

    fireEvent.click(screen.getByLabelText("Select Alpha"));
    fireEvent.click(screen.getByLabelText("Select Gamma"), { shiftKey: true });

    expect(screen.getByLabelText("Select Alpha")).toBeChecked();
    expect(screen.getByLabelText("Select Beta")).not.toBeChecked();
    expect(screen.getByLabelText("Select Gamma")).toBeChecked();
  });

  test("Escape clears bulk selection unless a modal, popover, or text input is active", () => {
    render(
      <div>
        <input data-testid="search-input" />
        <ControlledTableHarness />
      </div>,
    );

    fireEvent.click(screen.getByLabelText("Select Alpha"));
    fireEvent.click(screen.getByLabelText("Select Beta"));
    expect(screen.getByLabelText("Select Alpha")).toBeChecked();
    expect(screen.getByLabelText("Select Beta")).toBeChecked();

    // Suppressed inside a text input.
    fireEvent.keyDown(screen.getByTestId("search-input"), { key: "Escape" });
    expect(screen.getByLabelText("Select Alpha")).toBeChecked();

    // Suppressed while a modal is open.
    const modal: HTMLDivElement = document.createElement("div");
    modal.setAttribute("role", "dialog");
    modal.setAttribute("aria-modal", "true");
    document.body.appendChild(modal);
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByLabelText("Select Alpha")).toBeChecked();
    modal.remove();

    // Suppressed while a LayeredPopover is open.
    const popover: HTMLDivElement = document.createElement("div");
    popover.className = LAYERED_POPOVER_CLASS_NAME;
    document.body.appendChild(popover);
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByLabelText("Select Alpha")).toBeChecked();
    popover.remove();

    // Otherwise clears selection cleanly.
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByLabelText("Select Alpha")).not.toBeChecked();
    expect(screen.getByLabelText("Select Beta")).not.toBeChecked();
  });
});

describe("Table Linear-style keyboard navigation (j/k/x/Enter)", () => {
  test("j/k moves active-row highlight, x toggles bulk checkbox, Enter opens clickable row", () => {
    const opened: Array<string> = [];

    render(
      <ControlledTableHarness
        onRowOpen={(item: TestRow): void => {
          opened.push(item.name);
        }}
      />,
    );

    const getRow: (name: string) => HTMLElement = (
      name: string,
    ): HTMLElement => {
      return screen.getByText(name).closest("tr") as HTMLElement;
    };

    // Initially no active row.
    expect(getRow("Alpha")).not.toHaveAttribute("data-active-row");

    // j activates row 0, j moves to row 1, k moves back to row 0.
    fireEvent.keyDown(document.body, { key: "j" });
    expect(getRow("Alpha")).toHaveAttribute("data-active-row", "true");
    expect(getRow("Alpha")).toHaveAttribute("aria-selected", "true");

    fireEvent.keyDown(document.body, { key: "j" });
    expect(getRow("Alpha")).not.toHaveAttribute("data-active-row");
    expect(getRow("Beta")).toHaveAttribute("data-active-row", "true");

    // x toggles Beta selection on and off.
    fireEvent.keyDown(document.body, { key: "x" });
    expect(within(getRow("Beta")).getByRole("checkbox")).toBeChecked();

    fireEvent.keyDown(document.body, { key: "x" });
    expect(within(getRow("Beta")).getByRole("checkbox")).not.toBeChecked();

    // Enter opens Beta.
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(opened).toEqual(["Beta"]);

    // k moves back to Alpha and Escape dismisses active-row highlight.
    fireEvent.keyDown(document.body, { key: "k" });
    expect(getRow("Alpha")).toHaveAttribute("data-active-row", "true");

    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(getRow("Alpha")).not.toHaveAttribute("data-active-row");
  });

  test("j/k/x/Enter are suppressed inside inputs, modals, open popovers, and Enter respects focused buttons", () => {
    const opened: Array<string> = [];

    render(
      <div>
        <input data-testid="text-field" />
        <button type="button" data-testid="other-button">
          Click me
        </button>
        <ControlledTableHarness
          onRowOpen={(item: TestRow): void => {
            opened.push(item.name);
          }}
        />
      </div>,
    );

    // Inside input -> ignored.
    fireEvent.keyDown(screen.getByTestId("text-field"), { key: "j" });
    expect(screen.getByText("Alpha").closest("tr")).not.toHaveAttribute(
      "data-active-row",
    );

    // Inside modal -> ignored.
    const modal: HTMLDivElement = document.createElement("div");
    modal.setAttribute("role", "dialog");
    modal.setAttribute("aria-modal", "true");
    document.body.appendChild(modal);
    fireEvent.keyDown(document.body, { key: "j" });
    expect(screen.getByText("Alpha").closest("tr")).not.toHaveAttribute(
      "data-active-row",
    );
    modal.remove();

    // Move to Alpha, then focus a button and press Enter -> must NOT open row.
    fireEvent.keyDown(document.body, { key: "j" });
    expect(screen.getByText("Alpha").closest("tr")).toHaveAttribute(
      "data-active-row",
      "true",
    );

    const otherButton: HTMLElement = screen.getByTestId("other-button");
    otherButton.focus();
    fireEvent.keyDown(otherButton, { key: "Enter" });
    expect(opened).toEqual([]);
  });
});
