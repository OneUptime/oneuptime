import AlertState from "../../../Models/DatabaseModels/AlertState";
import Label from "../../../Models/DatabaseModels/Label";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import EntityDropdown from "../../../UI/Components/EntityDropdown/EntityDropdown";
import getJestMockFunction, { MockFunction } from "../../../Tests/MockType";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React, { ReactElement } from "react";

/*
 * EntityDropdown's isOptionOffered prop: which of the records the list holds
 * are offered - a project's states, less the ones that are for other labels
 * than the form's (issue #13775). It is asked of the list as it is drawn, so
 * it holds for what the server answered and for what the form read before,
 * and the answer may change while the list stays as it is.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

const CREATED: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000001";
const CSR_SENT: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000002";
const RESOLVED: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000003";

const ROWS: Array<{ _id: string; name: string }> = [
  { _id: CREATED, name: "Created" },
  { _id: CSR_SENT, name: "CSR sent" },
  { _id: RESOLVED, name: "Resolved" },
];

function options(): Array<string> {
  return screen.queryAllByRole("option").map((option: HTMLElement): string => {
    return (option.textContent || "").trim();
  });
}

async function flush(): Promise<void> {
  await act(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
}

function StatePicker(props: {
  value?: string | undefined;
  offered: Array<string>;
  // What the form had read before the list was opened.
  options?: Array<DropdownOption> | undefined;
}): ReactElement {
  return (
    <EntityDropdown
      ariaLabel="Initial State"
      modelType={AlertState}
      labelField="name"
      valueField="_id"
      sort={{ order: SortOrder.Ascending }}
      options={props.options || []}
      value={props.value}
      isOptionOffered={(option: DropdownOption): boolean => {
        return props.offered.includes(option.value.toString());
      }}
    />
  );
}

async function open(): Promise<void> {
  fireEvent.click(screen.getByRole("combobox", { name: "Initial State" }));
  await flush();
}

// A dropdown that holds a value shows it on a button, which opens the list.
async function openFrom(value: string): Promise<void> {
  fireEvent.click(screen.getByRole("button", { name: value }));
  await flush();
}

beforeEach(() => {
  getListMock.mockReset();
  getListMock.mockImplementation(() => {
    return Promise.resolve({ data: ROWS, count: ROWS.length });
  });
});

afterEach(() => {
  cleanup();
});

describe("EntityDropdown isOptionOffered", () => {
  test("leaves out what is not offered, of the server's answer and of what the form had read", async () => {
    for (const read of [
      [],
      ROWS.map((row: { _id: string; name: string }): DropdownOption => {
        return { value: row._id, label: row.name };
      }),
    ]) {
      render(<StatePicker offered={[CREATED, RESOLVED]} options={read} />);
      await open();

      expect(options()).toEqual(["Created", "Resolved"]);
      cleanup();
    }
  });

  test("goes by what its caller says now, with nothing read again", async () => {
    const { rerender } = render(<StatePicker offered={[CREATED, RESOLVED]} />);
    await open();
    expect(options()).toEqual(["Created", "Resolved"]);
    const reads: number = getListMock.mock.calls.length;

    rerender(<StatePicker offered={[CREATED, CSR_SENT, RESOLVED]} />);
    await flush();

    expect(options()).toEqual(["Created", "CSR sent", "Resolved"]);
    expect(getListMock).toHaveBeenCalledTimes(reads);
  });

  test("keeps what is picked in the list, named, though it is not offered", async () => {
    render(<StatePicker value={CSR_SENT} offered={[CREATED, RESOLVED]} />);
    await flush();
    await openFrom("CSR sent");

    expect(options()).toEqual(["Created", "CSR sent", "Resolved"]);
  });

  test("the arrow keys walk the options offered, and Enter picks one of them", async () => {
    const onChange: MockFunction = getJestMockFunction();
    render(
      <EntityDropdown
        ariaLabel="Initial State"
        modelType={AlertState}
        labelField="name"
        valueField="_id"
        onChange={onChange as never}
        isOptionOffered={(option: DropdownOption): boolean => {
          return option.value !== CSR_SENT;
        }}
      />,
    );
    await open();
    const input: HTMLElement = screen.getByRole("combobox", {
      name: "Initial State",
    });

    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(onChange.mock.calls[0]![0]).toBe(RESOLVED);
  });

  test("with nothing offered, the list does not say that everything is picked", async () => {
    render(<StatePicker offered={[]} />);
    await open();

    expect(options()).toEqual([]);
    expect(screen.getByTestId("entity-dropdown-empty-list").textContent).toBe(
      "Nothing to pick yet.",
    );
  });

  test("a dropdown that is not told offers every record, as before", async () => {
    render(
      <EntityDropdown
        ariaLabel="Initial State"
        modelType={Label}
        labelField="name"
        valueField="_id"
      />,
    );
    await open();

    expect(options()).toEqual(["Created", "CSR sent", "Resolved"]);
  });
});
