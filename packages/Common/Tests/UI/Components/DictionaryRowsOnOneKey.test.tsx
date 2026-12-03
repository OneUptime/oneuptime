import DictionaryForm, {
  ValueType,
} from "../../../UI/Components/Dictionary/Dictionary";
import { DictionaryEntryValue } from "../../../UI/Components/Dictionary/DictionaryFilterOperator";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotWildcard from "../../../Types/BaseDatabase/NotWildcard";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import Dictionary from "../../../Types/Dictionary";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * ROWS THAT SHARE A KEY ALL APPLY, IN THE METRIC QUERY FORM (#12631).
 *
 * The metrics search bar ANDs `@k8s.pod.name:web-* @k8s.pod.name:*-eu`
 * into two filters on one key, and a metrics list matches its names on
 * them. A chart opened from such a list holds them as an array, which the
 * chart's form had no row for: it drew one blank row, and a later row on a
 * key replaced an earlier one. With joinsRowsOnOneKey (the metric query
 * form sets it) each filter is its own row, and rows on one key go out as
 * every one of them.
 */

const POD: string = "k8s.pod.name";
const ENVIRONMENT: string = "deployment.environment";

interface Rendered {
  lastEmitted: () => Dictionary<DictionaryEntryValue> | undefined;
}

function renderForm(input: {
  initialValue?: Dictionary<unknown>;
  joinsRowsOnOneKey?: boolean;
}): Rendered {
  const emitted: Array<Dictionary<DictionaryEntryValue>> = [];

  render(
    <DictionaryForm
      keys={[POD, ENVIRONMENT]}
      enableOperators={true}
      joinsRowsOnOneKey={input.joinsRowsOnOneKey}
      valueTypes={[ValueType.Text]}
      addButtonSuffix="Attribute Filter"
      keyPlaceholder="Key"
      valuePlaceholder="Value"
      initialValue={
        (input.initialValue || {}) as Dictionary<DictionaryEntryValue>
      }
      onChange={(value: Dictionary<DictionaryEntryValue>) => {
        emitted.push(value);
      }}
    />,
  );

  return {
    lastEmitted: () => {
      return emitted[emitted.length - 1];
    },
  };
}

function rows(): Array<HTMLElement> {
  return screen.queryAllByTestId("dictionary-row");
}

function keyInputs(): Array<HTMLInputElement> {
  return screen.getAllByPlaceholderText("Key") as Array<HTMLInputElement>;
}

function valueInputs(): Array<HTMLInputElement> {
  return screen.queryAllByPlaceholderText("Value") as Array<HTMLInputElement>;
}

// The operator each row compares with, in row order.
function operators(): Array<string> {
  return screen
    .getAllByTestId("dropdown-value-label")
    .map((label: HTMLElement): string => {
      return label.textContent || "";
    });
}

function addRow(key: string, value: string): void {
  fireEvent.click(screen.getByText("Add Attribute Filter"));
  const index: number = keyInputs().length - 1;
  fireEvent.change(keyInputs()[index]!, { target: { value: key } });
  fireEvent.change(valueInputs()[valueInputs().length - 1]!, {
    target: { value: value },
  });
}

function pickOperator(rowIndex: number, label: string): void {
  const select: HTMLElement = screen.getAllByRole("combobox", {
    name: "Operator",
  })[rowIndex]!;
  fireEvent.keyDown(select, { key: "ArrowDown" });
  const option: HTMLElement = screen.getByText(label);
  fireEvent.mouseDown(option);
  fireEvent.click(option);
}

function sameKeyAnd(): Dictionary<unknown> {
  return {
    [POD]: [new Wildcard<string>(["web-*"]), new Wildcard<string>(["*-eu"])],
    [ENVIRONMENT]: new IsNull(),
  };
}

afterEach(() => {
  cleanup();
});

describe("a stored same-key AND, in a form that joins rows on one key", () => {
  test("each of its filters is drawn as its own row", () => {
    renderForm({ initialValue: sameKeyAnd(), joinsRowsOnOneKey: true });

    expect(rows()).toHaveLength(3);
    expect(
      keyInputs().map((input: HTMLInputElement): string => {
        return input.value;
      }),
    ).toEqual([POD, POD, ENVIRONMENT]);
    expect(operators()).toEqual(["matches", "matches", "is empty"]);
    expect(
      valueInputs().map((input: HTMLInputElement): string => {
        return input.value;
      }),
    ).toEqual(["web-*", "*-eu"]);
  });

  test("editing one of them keeps the other", () => {
    const rendered: Rendered = renderForm({
      initialValue: sameKeyAnd(),
      joinsRowsOnOneKey: true,
    });

    fireEvent.change(valueInputs()[1]!, { target: { value: "*-us" } });

    expect(rendered.lastEmitted()).toStrictEqual({
      [POD]: [new Wildcard<string>(["web-*"]), new Wildcard<string>(["*-us"])],
      [ENVIRONMENT]: new IsNull(),
    });
  });

  test("deleting one of them leaves the other, as a lone filter", () => {
    const rendered: Rendered = renderForm({
      initialValue: sameKeyAnd(),
      joinsRowsOnOneKey: true,
    });

    fireEvent.click(screen.getAllByTestId(`delete-${POD}`)[0]!);

    expect(rows()).toHaveLength(2);
    expect(rendered.lastEmitted()).toStrictEqual({
      [POD]: new Wildcard<string>(["*-eu"]),
      [ENVIRONMENT]: new IsNull(),
    });
  });

  test("a stored filter that is not a list still draws as one row", () => {
    renderForm({
      initialValue: { [ENVIRONMENT]: "production" },
      joinsRowsOnOneKey: true,
    });

    expect(rows()).toHaveLength(1);
    expect(valueInputs()[0]!.value).toBe("production");
  });
});

describe("rows typed on one key, in a form that joins them", () => {
  test("both apply, the second's operator as picked", () => {
    const rendered: Rendered = renderForm({ joinsRowsOnOneKey: true });

    addRow(POD, "web-*");
    pickOperator(0, "matches");
    addRow(POD, "web-9-*");
    pickOperator(1, "does not match");

    expect(rendered.lastEmitted()).toStrictEqual({
      [POD]: [
        new Wildcard<string>(["web-*"]),
        new NotWildcard<string>(["web-9-*"]),
      ],
    });
  });

  test("a plain value among them goes as an equality, which the analytics compiler reads in a list", () => {
    const rendered: Rendered = renderForm({ joinsRowsOnOneKey: true });

    addRow(POD, "web-1-eu");
    addRow(POD, "*-eu");
    pickOperator(1, "matches");

    expect(rendered.lastEmitted()).toStrictEqual({
      [POD]: [new EqualTo<string>("web-1-eu"), new Wildcard<string>(["*-eu"])],
    });
  });

  test("one row on a key is that row's value alone", () => {
    const rendered: Rendered = renderForm({ joinsRowsOnOneKey: true });

    addRow(POD, "web-1-eu");
    addRow(ENVIRONMENT, "production");

    expect(rendered.lastEmitted()).toStrictEqual({
      [POD]: "web-1-eu",
      [ENVIRONMENT]: "production",
    });
  });
});

describe("a form that does not join rows on one key (every other filter form)", () => {
  test("a later row on a key replaces an earlier one, as it always has", () => {
    const rendered: Rendered = renderForm({});

    addRow(POD, "web-1-eu");
    addRow(POD, "web-2-eu");

    expect(rendered.lastEmitted()).toStrictEqual({ [POD]: "web-2-eu" });
  });
});
