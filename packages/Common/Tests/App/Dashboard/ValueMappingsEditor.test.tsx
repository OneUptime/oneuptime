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
import ValueMappingsEditor, {
  VALUE_MAPPING_ROW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/ValueMappingsEditor";
import { COLOR_PICKER_SWATCHES } from "../../../UI/Components/ColorPicker/ColorPalette";
import { loadDragAndDrop } from "../../../UI/Components/DragAndDrop/DragAndDropLoader";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "../../../Types/Dashboard/DashboardValueMapping";
import {
  colorOf,
  getColorField,
  getSwatch,
  openPopover,
} from "../../UI/Components/ColorPicker/ColorPickerDriver";
import { dragRowByKeyboard } from "../../UI/Components/DragAndDrop/DragByKeyboard";

/*
 * The list of value mappings in a widget's settings, and in a table
 * column's (issues #22006, #16498), driven as a person does: add a line,
 * say what it is about, type its number or its range, its words, pick its
 * color, drag it to another place, take it away. What the widget stores is
 * what these assert.
 */

type MappingsChange = Mock<(value: DashboardValueMappings | undefined) => void>;

function Harness(props: {
  initial: DashboardValueMappings | undefined;
  unit?: string | undefined;
  isTextValue?: boolean | undefined;
  onChange: (value: DashboardValueMappings | undefined) => void;
}): ReactElement {
  const [value, setValue] = useState<DashboardValueMappings | undefined>(
    props.initial,
  );

  return (
    <ValueMappingsEditor
      value={value}
      unit={props.unit}
      isTextValue={props.isTextValue}
      onChange={(next: DashboardValueMappings | undefined): void => {
        setValue(next);
        props.onChange(next);
      }}
    />
  );
}

function renderEditor(
  initial?: DashboardValueMappings | undefined,
  options: {
    unit?: string | undefined;
    isTextValue?: boolean | undefined;
  } = {},
): MappingsChange {
  const onChange: MappingsChange =
    jest.fn<(value: DashboardValueMappings | undefined) => void>();

  render(<Harness initial={initial} onChange={onChange} {...options} />);

  return onChange;
}

function last(onChange: MappingsChange): DashboardValueMappings | undefined {
  expect(onChange.mock.calls.length).toBeGreaterThan(0);

  return onChange.mock.calls[onChange.mock.calls.length - 1]![0];
}

function rows(): Array<HTMLElement> {
  return screen.queryAllByTestId(VALUE_MAPPING_ROW_TEST_ID);
}

function type(testId: string, value: string): void {
  fireEvent.change(screen.getByTestId(testId), { target: { value } });
}

// Picks what a line is about in its list, as a person does.
function pickMatch(index: number, name: string): void {
  fireEvent.keyDown(within(rows()[index]!).getByRole("combobox"), {
    key: "ArrowDown",
  });

  const option: HTMLElement = screen.getByRole("option", { name });

  fireEvent.mouseDown(option);
  fireEvent.click(option);
}

beforeAll(async () => {
  // The library the lines are dragged with, loaded as a list opens.
  await loadDragAndDrop();
});

afterEach(() => {
  cleanup();
});

describe("adding a value mapping", () => {
  test("a widget without any shows the button alone", () => {
    renderEditor();

    expect(rows()).toHaveLength(0);
    expect(
      screen.getByRole("button", { name: "Add Value Mapping" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("value-mapping-show-value"),
    ).not.toBeInTheDocument();
  });

  test("101 reads DOWN: a value, its number and its words", () => {
    const onChange: MappingsChange = renderEditor(undefined, { unit: "%" });

    fireEvent.click(screen.getByTestId("value-mapping-add"));
    expect(rows()).toHaveLength(1);
    expect(rows()[0]).toHaveTextContent("Value");
    // The number is typed in the widget's unit.
    expect(rows()[0]).toHaveTextContent("%");

    type("value-mapping-value-0", "101");
    expect(screen.getByTestId("value-mapping-incomplete-0")).toHaveTextContent(
      "Add a text or a color to show.",
    );

    type("value-mapping-text-0", "DOWN");
    expect(
      screen.queryByTestId("value-mapping-incomplete-0"),
    ).not.toBeInTheDocument();
    expect(last(onChange)).toEqual({
      mappings: [
        {
          match: DashboardValueMappingMatch.Value,
          value: "101",
          text: "DOWN",
        },
      ],
    });
  });

  test("a range from 0 to 80 in green keeps its number", () => {
    const onChange: MappingsChange = renderEditor();

    fireEvent.click(screen.getByTestId("value-mapping-add"));
    pickMatch(0, "Range");

    expect(screen.getByRole("spinbutton", { name: "Minimum" })).toBe(
      screen.getByTestId("value-mapping-from-0"),
    );
    expect(screen.getByRole("spinbutton", { name: "Maximum" })).toBe(
      screen.getByTestId("value-mapping-to-0"),
    );

    type("value-mapping-from-0", "0");
    type("value-mapping-to-0", "80");

    const green: { name: string; hex: string } = COLOR_PICKER_SWATCHES.find(
      (swatch: { name: string }): boolean => {
        return swatch.name === "Green";
      },
    )!;

    openPopover(getColorField("value-mapping-color-0"));
    fireEvent.click(
      getSwatch(screen.getByTestId("color-picker-popup"), green.name),
    );

    expect(colorOf(getColorField("value-mapping-color-0"))).toBe(green.hex);
    expect(last(onChange)).toEqual({
      mappings: [
        {
          match: DashboardValueMappingMatch.Range,
          from: 0,
          to: 80,
          color: green.hex,
        },
      ],
    });
    // Nothing to put a value beside: its number is what shows.
    expect(
      screen.queryByTestId("value-mapping-show-value"),
    ).not.toBeInTheDocument();
  });

  test("no data asks for no value, and says what it reads without words", () => {
    const onChange: MappingsChange = renderEditor();

    fireEvent.click(screen.getByTestId("value-mapping-add"));
    pickMatch(0, "No data");

    expect(
      screen.queryByTestId("value-mapping-value-0"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("value-mapping-text-0")).toHaveAttribute(
      "placeholder",
      "No data",
    );

    type("value-mapping-text-0", "UNKNOWN");
    expect(last(onChange)).toEqual({
      mappings: [{ match: DashboardValueMappingMatch.NoData, text: "UNKNOWN" }],
    });
  });

  test("a column of words asks for a word, not a number", () => {
    const onChange: MappingsChange = renderEditor(undefined, {
      isTextValue: true,
    });

    fireEvent.click(screen.getByTestId("value-mapping-add"));
    expect(screen.getByRole("textbox", { name: "Value" })).toBe(
      screen.getByTestId("value-mapping-value-0"),
    );

    type("value-mapping-value-0", "failed");
    type("value-mapping-text-0", "Failed over");
    expect(last(onChange)!.mappings[0]).toEqual({
      match: DashboardValueMappingMatch.Value,
      value: "failed",
      text: "Failed over",
    });
  });
});

describe("changing one", () => {
  const SAVED: DashboardValueMappings = {
    mappings: [
      { match: DashboardValueMappingMatch.Value, value: "101", text: "DOWN" },
      {
        match: DashboardValueMappingMatch.Range,
        from: 0,
        to: 80,
        color: "#16a34a",
      },
      { match: DashboardValueMappingMatch.NoData, text: "UNKNOWN" },
    ],
  };

  test("the saved ones open as they were saved, and nothing is written", () => {
    const onChange: MappingsChange = renderEditor(SAVED);

    expect(
      rows().map((row: HTMLElement): string | null => {
        return row.getAttribute("data-match");
      }),
    ).toEqual(["Value", "Range", "NoData"]);
    expect(screen.getByTestId("value-mapping-value-0")).toHaveValue(101);
    expect(screen.getByTestId("value-mapping-from-1")).toHaveValue(0);
    expect(screen.getByTestId("value-mapping-to-1")).toHaveValue(80);
    expect(screen.getByTestId("value-mapping-text-2")).toHaveValue("UNKNOWN");
    expect(onChange).not.toHaveBeenCalled();
  });

  test("what it is about changes, its words and its color stay", () => {
    const onChange: MappingsChange = renderEditor(SAVED);

    pickMatch(1, "No data");
    expect(last(onChange)!.mappings[1]).toEqual({
      match: DashboardValueMappingMatch.NoData,
      color: "#16a34a",
    });
  });

  test("an end left empty is open, and a cleared text is taken off", () => {
    const onChange: MappingsChange = renderEditor(SAVED);

    type("value-mapping-to-1", "");
    expect(last(onChange)!.mappings[1]).toEqual({
      match: DashboardValueMappingMatch.Range,
      from: 0,
      color: "#16a34a",
    });

    type("value-mapping-text-0", "");
    expect(last(onChange)!.mappings[0]).toEqual({
      match: DashboardValueMappingMatch.Value,
      value: "101",
    });
  });

  test("a number half typed stays as typed, and one with decimals is kept whole", () => {
    const onChange: MappingsChange = renderEditor(SAVED);

    type("value-mapping-to-1", "79.99");
    expect(screen.getByTestId("value-mapping-to-1")).toHaveValue(79.99);
    expect(last(onChange)!.mappings[1]!.to).toBe(79.99);
  });

  test("taking one away leaves the others, each with its own fields", () => {
    const onChange: MappingsChange = renderEditor(SAVED);

    fireEvent.click(screen.getByTestId("value-mapping-remove-0"));

    expect(last(onChange)).toEqual({ mappings: SAVED.mappings.slice(1) });
    expect(rows()).toHaveLength(2);
    expect(screen.getByTestId("value-mapping-from-0")).toHaveValue(0);
    expect(screen.getByTestId("value-mapping-text-1")).toHaveValue("UNKNOWN");
  });

  test("taking the last one away stores nothing at all", () => {
    const onChange: MappingsChange = renderEditor({
      mappings: [SAVED.mappings[0]!],
      isValueShown: true,
    });

    fireEvent.click(screen.getByTestId("value-mapping-remove-0"));
    expect(last(onChange)).toBeUndefined();
    expect(rows()).toHaveLength(0);
  });
});

describe("their order", () => {
  const ORDER_NOTE: string =
    "When two fit the same value, the first in the list wins.";
  const ANY_NUMBER: DashboardValueMapping = {
    match: DashboardValueMappingMatch.Range,
    from: 0,
    color: "#16a34a",
  };
  const DOWN: DashboardValueMapping = {
    match: DashboardValueMappingMatch.Value,
    value: "101",
    text: "DOWN",
  };
  const NO_ANSWER: DashboardValueMapping = {
    match: DashboardValueMappingMatch.NoData,
  };

  function grips(): Array<string | null> {
    return screen
      .queryAllByTestId("drag-handle")
      .map((grip: HTMLElement): string | null => {
        return grip.getAttribute("aria-label");
      });
  }

  test("one alone has no place to go: no grip, and no word about it", () => {
    renderEditor({ mappings: [DOWN] });

    expect(grips()).toEqual([]);
    expect(screen.queryByText(ORDER_NOTE)).not.toBeInTheDocument();
  });

  test("each of several has a grip named after what it says, or is about", () => {
    renderEditor({
      mappings: [
        DOWN,
        ANY_NUMBER,
        { match: DashboardValueMappingMatch.Range, from: 80, to: 95 },
        { match: DashboardValueMappingMatch.Value, value: "7" },
        NO_ANSWER,
        { match: DashboardValueMappingMatch.Value },
      ],
    });

    expect(grips()).toEqual([
      "Drag to reorder DOWN",
      "Drag to reorder 0–",
      "Drag to reorder 80–95",
      "Drag to reorder 7",
      "Drag to reorder No data",
      "Drag to reorder",
    ]);
  });

  test("its use is said once a value fits two of them, and not before", () => {
    renderEditor({ mappings: [DOWN, NO_ANSWER] });
    expect(screen.queryByText(ORDER_NOTE)).not.toBeInTheDocument();

    // A range typed around 101, once it shows something.
    fireEvent.click(screen.getByTestId("value-mapping-add"));
    pickMatch(2, "Range");
    type("value-mapping-from-2", "100");
    expect(screen.queryByText(ORDER_NOTE)).not.toBeInTheDocument();
    type("value-mapping-text-2", "Too much");
    expect(screen.getByTestId("value-mapping-order")).toHaveTextContent(
      ORDER_NOTE,
    );

    type("value-mapping-to-2", "100");
    expect(screen.queryByText(ORDER_NOTE)).not.toBeInTheDocument();
  });

  test("a line is dragged before another, with its fields", async () => {
    const onChange: MappingsChange = renderEditor({
      mappings: [ANY_NUMBER, NO_ANSWER, DOWN],
      isValueShown: true,
    });

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder DOWN" }),
      -2,
    );

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(last(onChange)).toEqual({
      mappings: [DOWN, ANY_NUMBER, NO_ANSWER],
      isValueShown: true,
    });
    expect(screen.getByTestId("value-mapping-text-0")).toHaveValue("DOWN");
    expect(screen.getByTestId("value-mapping-from-1")).toHaveValue(0);
  });

  test("a line taken along keeps its own fields when another goes", async () => {
    const onChange: MappingsChange = renderEditor({
      mappings: [ANY_NUMBER, DOWN, NO_ANSWER],
    });

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder 0–" }),
      1,
    );
    fireEvent.click(screen.getByTestId("value-mapping-remove-0"));

    expect(last(onChange)).toEqual({ mappings: [ANY_NUMBER, NO_ANSWER] });
    expect(screen.getByTestId("value-mapping-from-0")).toHaveValue(0);
  });

  test("put down where it was, nothing is written", async () => {
    const onChange: MappingsChange = renderEditor({
      mappings: [ANY_NUMBER, DOWN],
    });

    await dragRowByKeyboard(
      screen.getByRole("button", { name: "Drag to reorder DOWN" }),
      0,
    );
    expect(onChange).not.toHaveBeenCalled();
  });

  /*
   * The library that drags is there before there are two lines to drag: a
   * line drawn anew as it comes would take the words being typed with it.
   */
  test("adding a second line leaves the first one's field as it was", async () => {
    renderEditor({ mappings: [DOWN] });
    await act(async () => {
      await loadDragAndDrop();
    });

    const text: HTMLElement = screen.getByTestId("value-mapping-text-0");

    text.focus();
    fireEvent.click(screen.getByTestId("value-mapping-add"));

    expect(rows()).toHaveLength(2);
    expect(grips()).toHaveLength(2);
    expect(screen.getByTestId("value-mapping-text-0")).toBe(text);
    expect(text).toHaveFocus();
  });
});

describe("the value beside its text", () => {
  test("is offered once a mapping has words, and kept with the others' changes", () => {
    const onChange: MappingsChange = renderEditor({
      mappings: [
        { match: DashboardValueMappingMatch.Value, value: "101", text: "DOWN" },
      ],
    });

    const toggle: HTMLElement = screen.getByRole("switch", {
      name: "Show the value beside its text",
    });

    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);
    expect(last(onChange)!.isValueShown).toBe(true);

    type("value-mapping-text-0", "Down");
    expect(last(onChange)).toEqual({
      mappings: [
        { match: DashboardValueMappingMatch.Value, value: "101", text: "Down" },
      ],
      isValueShown: true,
    });

    fireEvent.click(toggle);
    expect(last(onChange)).toEqual({
      mappings: [
        { match: DashboardValueMappingMatch.Value, value: "101", text: "Down" },
      ],
    });
  });

  test("is not offered for no data alone: there is no value to show", () => {
    renderEditor({
      mappings: [{ match: DashboardValueMappingMatch.NoData, text: "UNKNOWN" }],
    });

    expect(
      screen.queryByTestId("value-mapping-show-value"),
    ).not.toBeInTheDocument();
  });
});
