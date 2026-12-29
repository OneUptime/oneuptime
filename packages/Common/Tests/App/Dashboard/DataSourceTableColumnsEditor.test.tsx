import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import React, { ReactElement, useState } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import DataSourceTableColumnsEditor, {
  DATA_SOURCE_TABLE_COLUMN_ROW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/DataSourceTableColumnsEditor";
import { DataSourceTableColumnSetting } from "../../../Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import { TableThresholdStyle } from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMapping } from "../../../Types/Dashboard/DashboardValueMapping";
import DataSourceTableResult, {
  DataSourceTableColumnType,
} from "../../../Types/DataSource/DataSourceTableResult";
import { loadDragAndDrop } from "../../../UI/Components/DragAndDrop/DragAndDropLoader";
import { dragRowByKeyboard } from "../../UI/Components/DragAndDrop/DragByKeyboard";

/*
 * A Data Source table's columns in its settings (issue #22006): the ones its
 * query returns, in the table's order, each shown or hidden, moved by its
 * grip, and opened for its header, its numbers' unit, decimals and
 * thresholds, and its value mappings. Driven as a person does, the drag from
 * the keyboard, through the real drag and drop library.
 */

const RESULT: DataSourceTableResult = {
  columns: [
    {
      key: "interface",
      title: "interface",
      type: DataSourceTableColumnType.String,
    },
    { key: "value", title: "value", type: DataSourceTableColumnType.Number },
    { key: "seen", title: "seen", type: DataSourceTableColumnType.Date },
    {
      key: "timestamp",
      title: "timestamp",
      type: DataSourceTableColumnType.Date,
      isQueryTime: true,
    },
  ],
  rows: [
    {
      interface: "wan1",
      value: 41.7,
      seen: "2026-12-29T09:00:00.000Z",
      timestamp: "2026-12-29T10:00:00.000Z",
    },
  ],
  truncated: false,
} as unknown as DataSourceTableResult;

const NOTHING_RETURNED: DataSourceTableResult = {
  ...RESULT,
  columns: [],
  rows: [],
};

type ColumnsChange = Mock<
  (columns: Array<DataSourceTableColumnSetting>) => void
>;

function Harness(props: {
  initial: unknown;
  result: DataSourceTableResult | null;
  onChange: (columns: Array<DataSourceTableColumnSetting>) => void;
}): ReactElement {
  const [value, setValue] = useState<unknown>(props.initial);

  return (
    <DataSourceTableColumnsEditor
      value={value}
      result={props.result}
      thresholdStyle={TableThresholdStyle.Text}
      onChange={(columns: Array<DataSourceTableColumnSetting>): void => {
        setValue(columns);
        props.onChange(columns);
      }}
    />
  );
}

async function renderEditor(
  initial: unknown,
  result: DataSourceTableResult | null = RESULT,
): Promise<ColumnsChange> {
  const onChange: ColumnsChange =
    jest.fn<(columns: Array<DataSourceTableColumnSetting>) => void>();

  render(<Harness initial={initial} result={result} onChange={onChange} />);
  // The library is loaded as the list is drawn.
  await act(async () => {
    await loadDragAndDrop();
  });

  return onChange;
}

function last(onChange: ColumnsChange): Array<DataSourceTableColumnSetting> {
  expect(onChange.mock.calls.length).toBeGreaterThan(0);

  return onChange.mock.calls[onChange.mock.calls.length - 1]![0];
}

// The list as it reads: each column's key, and whether it is shown.
function listed(): Array<[string | null, boolean]> {
  return screen
    .queryAllByTestId(DATA_SOURCE_TABLE_COLUMN_ROW_TEST_ID)
    .map((row: HTMLElement, index: number): [string | null, boolean] => {
      return [
        row.getAttribute("data-column"),
        (
          screen.getByTestId(
            `data-source-table-column-shown-${index}`,
          ) as HTMLInputElement
        ).checked,
      ];
    });
}

// The keys of the columns, in the order stored last.
function lastOrder(onChange: ColumnsChange): Array<string> {
  return last(onChange).map((column: DataSourceTableColumnSetting): string => {
    return column.key;
  });
}

beforeAll(async () => {
  await loadDragAndDrop();
});

afterEach(() => {
  cleanup();
});

describe("the columns of a Data Source table", () => {
  test("a new table lists what its query returns, the query's own time hidden", async () => {
    await renderEditor([]);

    expect(listed()).toEqual([
      ["interface", true],
      ["value", true],
      ["seen", true],
      ["timestamp", false],
    ]);
  });

  test("a table saved before it had settings shows them all, as it is drawn", async () => {
    const onChange: ColumnsChange = await renderEditor(undefined);

    expect(listed()).toEqual([
      ["interface", true],
      ["value", true],
      ["seen", true],
      ["timestamp", true],
    ]);
    expect(onChange).not.toHaveBeenCalled();
  });

  test("before the query returns rows it says where they will show", async () => {
    await renderEditor([], NOTHING_RETURNED);
    expect(
      screen.getByTestId("data-source-table-columns-empty"),
    ).toHaveTextContent("The columns show here once the query returns rows.");

    cleanup();
    await renderEditor([], null);
    expect(
      screen.getByTestId("data-source-table-columns-empty"),
    ).toBeInTheDocument();
  });

  test("the first change says every column, so that nothing else moves", async () => {
    const onChange: ColumnsChange = await renderEditor(undefined);

    fireEvent.click(screen.getByRole("checkbox", { name: "Show timestamp" }));

    expect(last(onChange)).toEqual([
      { key: "interface" },
      { key: "value" },
      { key: "seen" },
      { key: "timestamp", isHidden: true },
    ]);

    fireEvent.click(screen.getByRole("checkbox", { name: "Show timestamp" }));
    expect(last(onChange)[3]).toEqual({ key: "timestamp" });
  });

  test("the last one shown cannot be hidden, and says why", async () => {
    await renderEditor([
      { key: "interface" },
      { key: "value", isHidden: true },
      { key: "seen", isHidden: true },
      { key: "timestamp", isHidden: true },
    ]);

    const onlyOne: HTMLElement = screen.getByRole("checkbox", {
      name: "Show interface",
    });

    expect(onlyOne).toBeDisabled();
    expect(onlyOne.closest("[title]")).toHaveAttribute(
      "title",
      "A table shows at least one column.",
    );
    expect(screen.getByRole("checkbox", { name: "Show value" })).toBeEnabled();
  });

  test("a column is moved by its grip, which is named after it", async () => {
    const onChange: ColumnsChange = await renderEditor([]);

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder value" }),
      -1,
    );

    expect(lastOrder(onChange)).toEqual([
      "value",
      "interface",
      "seen",
      "timestamp",
    ]);
    expect(listed()[0]).toEqual(["value", true]);
  });

  test("the only column has nowhere to go, and no grip", async () => {
    await renderEditor([], {
      ...RESULT,
      columns: [RESULT.columns[1]!],
    });

    expect(listed()).toEqual([["value", true]]);
    expect(screen.queryByTestId("drag-handle")).not.toBeInTheDocument();
  });
});

describe("a column opened", () => {
  function open(index: number): HTMLElement {
    const name: HTMLElement = screen.getByTestId(
      `data-source-table-column-open-${index}`,
    );

    fireEvent.click(name);
    expect(name).toHaveAttribute("aria-expanded", "true");

    return name;
  }

  test("a number has a header, decimals, a unit, thresholds and value mappings", async () => {
    const onChange: ColumnsChange = await renderEditor([]);

    open(1);

    const header: HTMLElement = screen.getByRole("textbox", {
      name: "Column header",
    });

    // The query's own name for it, until it is given another.
    expect(header).toHaveAttribute("placeholder", "value");
    fireEvent.change(header, { target: { value: "Utilization" } });
    fireEvent.change(screen.getByRole("spinbutton", { name: "Decimals" }), {
      target: { value: "1" },
    });
    fireEvent.change(screen.getByRole("textbox", { name: "Unit" }), {
      target: { value: "%" },
    });
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Color by thresholds" }),
    );
    fireEvent.click(screen.getByTestId("value-mapping-add-1"));
    fireEvent.change(screen.getByTestId("value-mapping-value-0-1"), {
      target: { value: "101" },
    });
    fireEvent.change(screen.getByTestId("value-mapping-text-0-1"), {
      target: { value: "DOWN" },
    });

    expect(last(onChange)[1]).toEqual({
      key: "value",
      header: "Utilization",
      decimals: 1,
      unit: "%",
      // A percent column's own start, as in a metric table's settings.
      thresholds: { warning: 80, critical: 90, direction: "HigherIsWorse" },
      valueMappings: {
        mappings: [{ match: "Value", value: "101", text: "DOWN" }],
      },
    });
    // Its new name leads, with the query's own beside it.
    expect(
      screen.getByTestId("data-source-table-column-open-1"),
    ).toHaveTextContent("Utilizationvalue");
  });

  /*
   * Two lists that drag, one in a row of the other. Each grip moves the rows
   * of its own: the mappings leave the columns where they are, and a column
   * takes its mappings along.
   */
  test("its value mappings are put in order in its card, and the columns by theirs", async () => {
    const onChange: ColumnsChange = await renderEditor([
      { key: "interface" },
      {
        key: "value",
        valueMappings: {
          mappings: [
            { match: "Range", from: 0, text: "Up" },
            { match: "Value", value: "101", text: "DOWN" },
          ],
        },
      },
    ]);

    open(1);

    const card: HTMLElement = screen.getByTestId(
      "table-column-value-mappings-1",
    );

    expect(within(card).getAllByTestId("drag-handle")).toHaveLength(2);
    expect(within(card).getByTestId("value-mapping-order-1")).toHaveTextContent(
      "When two fit the same value, the first in the list wins.",
    );

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder DOWN" }),
      -1,
    );

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(lastOrder(onChange)).toEqual([
      "interface",
      "value",
      "seen",
      "timestamp",
    ]);
    expect(last(onChange)[1]!.valueMappings).toEqual({
      mappings: [
        { match: "Value", value: "101", text: "DOWN" },
        { match: "Range", from: 0, text: "Up" },
      ],
    });

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder value" }),
      -1,
    );

    expect(onChange).toHaveBeenCalledTimes(2);
    expect(lastOrder(onChange)).toEqual([
      "value",
      "interface",
      "seen",
      "timestamp",
    ]);
    expect(
      last(onChange)[0]!.valueMappings!.mappings.map(
        (mapping: DashboardValueMapping): string | undefined => {
          return mapping.text;
        },
      ),
    ).toEqual(["DOWN", "Up"]);
    // Still open, at its new place.
    expect(screen.getByTestId("value-mapping-text-0-0")).toHaveValue("DOWN");
  });

  test("a setting that is cleared is taken off it", async () => {
    const onChange: ColumnsChange = await renderEditor([
      { key: "value", header: "Utilization", decimals: 1, unit: "%" },
    ]);

    open(0);
    fireEvent.change(screen.getByRole("textbox", { name: "Column header" }), {
      target: { value: "" },
    });
    fireEvent.change(screen.getByRole("spinbutton", { name: "Decimals" }), {
      target: { value: "" },
    });
    fireEvent.change(screen.getByRole("textbox", { name: "Unit" }), {
      target: { value: "" },
    });

    expect(last(onChange)[0]).toEqual({ key: "value" });
  });

  test("words have a header and value mappings by word, a time a header alone", async () => {
    await renderEditor([]);

    open(0);
    expect(
      screen.queryByRole("textbox", { name: "Unit" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("checkbox", { name: "Color by thresholds" }),
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("value-mapping-add-0"));
    expect(screen.getByRole("textbox", { name: "Value" })).toBeInTheDocument();

    cleanup();
    await renderEditor([]);
    open(2);
    expect(
      screen.getByRole("textbox", { name: "Column header" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("value-mapping-add-2")).not.toBeInTheDocument();
  });
});

describe("a column the query no longer returns", () => {
  const SAVED: Array<DataSourceTableColumnSetting> = [
    { key: "interface" },
    { key: "site", header: "Site" },
    { key: "value", unit: "%" },
  ];

  test("says so, keeps its settings, and can be taken off the list", async () => {
    const onChange: ColumnsChange = await renderEditor(SAVED);

    expect(
      screen.getByTestId("data-source-table-column-gone-1"),
    ).toHaveTextContent("Not in the query's result");
    expect(
      screen.queryByTestId("data-source-table-column-gone-0"),
    ).not.toBeInTheDocument();

    // Another column's change leaves it where it is.
    fireEvent.click(screen.getByRole("checkbox", { name: "Show value" }));
    expect(last(onChange)[1]).toEqual({ key: "site", header: "Site" });

    fireEvent.click(screen.getByTestId("data-source-table-column-remove-1"));
    expect(
      last(onChange).map((column: DataSourceTableColumnSetting): string => {
        return column.key;
      }),
    ).toEqual(["interface", "value", "seen", "timestamp"]);
  });

  test("is not called gone while the query returns no rows at all", async () => {
    await renderEditor(SAVED, NOTHING_RETURNED);

    expect(listed()).toHaveLength(3);
    expect(
      screen.queryByTestId("data-source-table-column-gone-1"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("data-source-table-column-remove-1"),
    ).not.toBeInTheDocument();
  });

  test("does not count as the one a table must show", async () => {
    await renderEditor([
      { key: "site", header: "Site" },
      { key: "interface" },
      { key: "value", isHidden: true },
      { key: "seen", isHidden: true },
      { key: "timestamp", isHidden: true },
    ]);

    expect(
      screen.getByRole("checkbox", { name: "Show interface" }),
    ).toBeDisabled();
  });
});
