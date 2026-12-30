import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import * as React from "react";
import TableFoldedValues, {
  TABLE_FOLDED_MAIN_CLASS_NAMES,
  TABLE_FOLDED_MAIN_LINE_CLASS_NAME,
  TABLE_FOLDED_VALUES_TEST_ID,
  TABLE_FOLDED_VALUE_BREAK_TEST_ID,
  TABLE_FOLDED_VALUE_CLASS_NAME,
  TABLE_FOLDED_VALUE_TEST_ID,
  TABLE_FOLDED_VALUE_TITLE_TEST_ID,
  TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME,
  TABLE_VALUE_LOADING_ATTRIBUTE,
  TableFoldedMainLayout,
} from "../../../../UI/Components/Table/TableFoldedValues";
import TableEmptyValue from "../../../../UI/Components/Table/TableEmptyValue";
import {
  getColumnsFoldedInto,
  getColumnsFoldingFirst,
  getDrawnTableColumns,
} from "../../../../UI/Components/Table/FoldedColumns";
import { TableFitStep } from "../../../../UI/Components/Table/TableFit";
import { TABLE_SHRINKABLE_ATTRIBUTE } from "../../../../UI/Components/Table/TableLayout";
import Column from "../../../../UI/Components/Table/Types/Column";
import Columns from "../../../../UI/Components/Table/Types/Columns";
import FieldType from "../../../../UI/Components/Types/FieldType";
import GenericObject from "../../../../Types/GenericObject";
import { LEFT_TO_RIGHT } from "../../../../Types/ReadingDirection";
import {
  CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "../../../../UI/Utils/LineDirection";

/*
 * A column folded into another's cell (Column.foldInto): where a list does
 * not fit its card - the incidents list beside a side menu at 1280px ran
 * 560px past it - the table itself shows the folded column's value under
 * the value of the column it names, on a line of its own: an incident's
 * labels and owners under its title, its severity under its state, how
 * long it lasted under when it was declared. Every value stays on the row.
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

afterEach(() => {
  cleanup();
});

describe("TableFoldedValues", () => {
  test("with nothing folded into it, the cell is its own value and nothing more", () => {
    render(
      <div data-testid="cell">
        <TableFoldedValues main={<span>Checkout API</span>} folded={[]} />
      </div>,
    );

    const cell: HTMLElement = screen.getByTestId("cell");

    expect(cell.innerHTML).toBe("<span>Checkout API</span>");
    expect(screen.queryByTestId(TABLE_FOLDED_VALUES_TEST_ID)).toBeNull();
  });

  test("an empty folded value draws no line: the quiet dash and nothing at all are left out", () => {
    render(
      <div data-testid="cell">
        <TableFoldedValues
          main={<span>Checkout API</span>}
          folded={[
            { title: "Labels", content: <TableEmptyValue /> },
            { title: "Owners", content: null },
            { title: "Note", content: "   " },
          ]}
        />
      </div>,
    );

    expect(screen.getByTestId("cell").innerHTML).toBe(
      "<span>Checkout API</span>",
    );
  });

  test("each folded value is a line of its own under the cell's, its column named for a screen reader", () => {
    render(
      <TableFoldedValues
        main={<span>Checkout API returns 502</span>}
        folded={[
          { title: "Labels", content: <span>production</span> },
          { title: "Owners", content: <span>Ada Lovelace</span> },
        ]}
      />,
    );

    const box: HTMLElement = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID);
    const lines: Array<HTMLElement> = screen.getAllByTestId(
      TABLE_FOLDED_VALUE_TEST_ID,
    );

    expect(box.firstElementChild).toHaveTextContent("Checkout API returns 502");
    expect(lines).toHaveLength(2);
    expect(lines[0]).toHaveTextContent("Labelsproduction");
    expect(within(lines[0]!).getByText("Labels")).toHaveClass("sr-only");
    expect(within(lines[1]!).getByText("Owners")).toHaveClass("sr-only");
    expect(lines[0]).toHaveClass(...TABLE_FOLDED_VALUE_CLASS_NAME.split(" "));
  });

  /*
   * Its words wrap (min-w-0), but the longest of them still counts in the
   * column's width: a name under the German "Bestätigt" made the State
   * column 43px wider, and the alerts list scrolled for it (#21627).
   */
  test("one held to the column's width takes no room of its own, and the others wrap as they did", () => {
    render(
      <TableFoldedValues
        main={<span>Bestätigt</span>}
        folded={[
          {
            title: "Acknowledged By",
            content: <span>Maximiliana Featherstonehaugh-Cholmondeley</span>,
            isWidthTheColumns: true,
          },
          { title: "Severity", content: <span>Niedrig</span> },
        ]}
      />,
    );

    const [name, severity]: Array<HTMLElement> = screen.getAllByTestId(
      TABLE_FOLDED_VALUE_TEST_ID,
    );
    const held: Array<string> =
      TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME.split(" ");

    /*
     * The browser counts none of its words, but asks the column for room to
     * read one. Never a least width of its own: in a column narrower than
     * that, its words would run past the end and be cut off.
     */
    expect(held).toEqual(
      expect.arrayContaining([
        "[container-type:inline-size]",
        "[contain-intrinsic-inline-size:4rem]",
      ]),
    );
    expect(held.join(" ")).not.toContain("min-w-");
    expect(name).toHaveClass(...held);
    expect(name).not.toHaveClass("min-w-0");
    expect(severity).toHaveClass("min-w-0");
    expect(severity).not.toHaveClass("[container-type:inline-size]");
  });

  test("a value that does not say what it is shows its column's name before it", () => {
    render(
      <TableFoldedValues
        main={<span>Executed</span>}
        folded={[
          {
            title: "Acknowledged By",
            content: <span>Ada Lovelace</span>,
            isTitleShown: true,
          },
        ]}
      />,
    );

    const title: HTMLElement = screen.getByTestId(
      TABLE_FOLDED_VALUE_TITLE_TEST_ID,
    );

    expect(title).toHaveTextContent("Acknowledged By");
    expect(title).not.toHaveClass("sr-only");
  });

  /*
   * #8345: the title's margin is no space, so "Warnung" and the value's
   * first word "Ungewöhnlich" were one unbreakable word: a German check's
   * folded alert held its Status column wider than any of its words, and at
   * 1100px beside the side menu the list ran under its sticky Run Now
   * column (measured in Chromium, E2E/ModelTables/DataObservabilityLists).
   */
  test("the line may break between a shown title and its value, and reads as before", () => {
    render(
      <TableFoldedValues
        main={<span>Bestanden</span>}
        folded={[
          {
            title: "Warnung",
            content: <span>Ungewöhnlich hoch</span>,
            isTitleShown: true,
          },
        ]}
      />,
    );

    const line: HTMLElement = screen.getByTestId(TABLE_FOLDED_VALUE_TEST_ID);
    const title: HTMLElement = screen.getByTestId(
      TABLE_FOLDED_VALUE_TITLE_TEST_ID,
    );
    const breakAfterTitle: HTMLElement = screen.getByTestId(
      TABLE_FOLDED_VALUE_BREAK_TEST_ID,
    );

    // A break opportunity right after the title, before the value.
    expect(breakAfterTitle.tagName).toBe("WBR");
    expect(title.nextElementSibling).toBe(breakAfterTitle);
    expect(breakAfterTitle.nextElementSibling).toHaveTextContent(
      "Ungewöhnlich hoch",
    );
    // It adds no words: the line still reads the title, then the value.
    expect(line.textContent).toBe("WarnungUngewöhnlich hoch");
    // The line itself wraps.
    expect(line.className.split(" ")).toContain("whitespace-normal");
  });

  test("a value whose title is for a screen reader alone has no break of its own", () => {
    render(
      <TableFoldedValues
        main={<span>Executed</span>}
        folded={[{ title: "Duration", content: <span>2 minutes</span> }]}
      />,
    );

    expect(
      screen.queryByTestId(TABLE_FOLDED_VALUE_BREAK_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("a line's value is a box the table may cut short as one; a date's cell is not", () => {
    const { rerender } = render(
      <TableFoldedValues
        main={<span>Checkout API</span>}
        folded={[{ title: "Owners", content: <span>Ada</span> }]}
      />,
    );

    const box: HTMLElement = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID);

    expect(box).toHaveAttribute(TABLE_SHRINKABLE_ATTRIBUTE, "true");
    expect(box).toHaveClass("grid", "grid-cols-1");
    // Every part of it ends in "..." of its own.
    for (const part of Array.from(box.children)) {
      expect(part).toHaveAttribute(TABLE_SHRINKABLE_ATTRIBUTE, "true");
    }
    expect(box.firstElementChild).toHaveClass(
      ...TABLE_FOLDED_MAIN_CLASS_NAMES[TableFoldedMainLayout.Line].split(" "),
    );

    rerender(
      <TableFoldedValues
        main={<span>Oct 22, 7:25 AM</span>}
        mainLayout={TableFoldedMainLayout.Whole}
        folded={[{ title: "Duration", content: <span>10 days</span> }]}
      />,
    );

    const dateBox: HTMLElement = screen.getByTestId(
      TABLE_FOLDED_VALUES_TEST_ID,
    );

    expect(dateBox).not.toHaveAttribute(TABLE_SHRINKABLE_ATTRIBUTE);
    expect(dateBox.firstElementChild).toHaveClass("whitespace-nowrap");
    expect(dateBox.firstElementChild).not.toHaveClass("text-ellipsis");
  });

  test("a title wraps onto a second line from its start before it is cut short - never one line cut after a few words", () => {
    render(
      <TableFoldedValues
        main={<a href="/incidents/1">Elevated latency on payments-db</a>}
        folded={[{ title: "Labels", content: <span>production</span> }]}
      />,
    );

    const main: Element = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID)
      .firstElementChild as Element;

    expect(TABLE_FOLDED_MAIN_CLASS_NAMES[TableFoldedMainLayout.Line]).toBe(
      TABLE_FOLDED_MAIN_LINE_CLASS_NAME,
    );
    // Its words wrap from their start: no one-line cut, no ellipsis there.
    expect(main).toHaveClass("min-w-0", "whitespace-normal", "break-words");
    expect(main).not.toHaveClass("whitespace-nowrap");
    expect(main).not.toHaveClass("text-ellipsis");
    // Two lines, then "...": a text value of inline parts is clamped.
    expect(TABLE_FOLDED_MAIN_LINE_CLASS_NAME).toContain(
      "[&:not(:has(>:is(div,p,ul,ol,table,[class*=flex],[class*=grid])))]:line-clamp-2",
    );
    // Nothing that would clip it on one line is left.
    const classes: Array<string> = TABLE_FOLDED_MAIN_LINE_CLASS_NAME.split(" ");

    for (const oneLine of ["truncate", "whitespace-nowrap", "line-clamp-1"]) {
      expect(classes).not.toContain(oneLine);
    }
  });

  test("a value laid out in boxes of its own is not clamped: a state over a line about it keeps both", () => {
    const { container } = render(
      <TableFoldedValues
        main={
          <div>
            <span>Executed</span>
            <p>Paged again (2 of 5)</p>
          </div>
        }
        folded={[{ title: "Acknowledged By", content: <span>Ada</span> }]}
      />,
    );

    const main: Element = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID)
      .firstElementChild as Element;

    /*
     * jsdom applies no :has() (nor any layout): what the clamp's variant
     * reads - a child that is a box of its own - is read here, and the
     * browser suite (ModelTables) measures the lines.
     */
    expect(main.firstElementChild?.tagName).toBe("DIV");
    expect(TABLE_FOLDED_MAIN_LINE_CLASS_NAME).toContain(
      ":is(div,p,ul,ol,table,",
    );
    expect(container).toHaveTextContent("Paged again (2 of 5)");
  });

  test("a value still on its way draws no line of its own: a folded 'Loading...' would grow every row and shrink it back", () => {
    render(
      <TableFoldedValues
        main={<span>Checkout API returns 502</span>}
        folded={[
          {
            title: "Owners",
            content: (
              <p {...{ [TABLE_VALUE_LOADING_ATTRIBUTE]: "true" }}>Loading...</p>
            ),
          },
        ]}
      />,
    );

    const line: HTMLElement = screen.getByTestId(TABLE_FOLDED_VALUE_TEST_ID);

    expect(TABLE_VALUE_LOADING_ATTRIBUTE).toBe("data-table-loading");
    expect(TABLE_FOLDED_VALUE_CLASS_NAME).toContain(
      "[&:has(>div>[data-table-loading]:only-child)]:hidden",
    );
    /*
     * The shape the rule's selector picks out (jsdom applies no :has()):
     * the line's value, a box whose only part is on its way.
     */
    const value: Element | null = line.querySelector(":scope > div");

    expect(value?.children).toHaveLength(1);
    expect(value?.firstElementChild).toHaveAttribute(
      TABLE_VALUE_LOADING_ATTRIBUTE,
      "true",
    );
  });

  test("a column of prose keeps wrapping above what is folded under it", () => {
    render(
      <TableFoldedValues
        main={<span>Investigate every new incident on the checkout path</span>}
        mainLayout={TableFoldedMainLayout.Wrap}
        folded={[{ title: "Status", content: <span>Enabled</span> }]}
      />,
    );

    const main: Element = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID)
      .firstElementChild as Element;

    expect(main).toHaveClass("whitespace-normal", "break-words");
    expect(main).not.toHaveClass("whitespace-nowrap");
  });

  /*
   * An English title on an Arabic page, over the page's labels and owners:
   * drawn the page's way, a title cut short to its two lines lost the start
   * of its second line ("...every EU region while the payments gateway").
   */
  test("a value that reads the other way from the page reads its own way; what is folded under it keeps the page's", () => {
    render(
      <TableFoldedValues
        main={
          <span>
            Checkout requests time out for customers in every EU region
          </span>
        }
        mainDirection={LEFT_TO_RIGHT}
        folded={[{ title: "Labels", content: <span>إنتاج</span> }]}
      />,
    );

    const values: HTMLElement = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID);
    const main: Element = values.firstElementChild as Element;

    expect(values).not.toHaveAttribute("dir");
    expect(main).toHaveAttribute("dir", "ltr");
    /*
     * Clamped to two lines, it is as wide as its words at the page's start
     * (text-end would draw a clamped line's "..." past its end).
     */
    expect(main).toHaveClass(
      ...TABLE_FOLDED_MAIN_LINE_CLASS_NAME.split(" "),
      ...CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME.split(" "),
    );
    expect(main).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
    expect(screen.getByTestId(TABLE_FOLDED_VALUE_TEST_ID)).not.toHaveAttribute(
      "dir",
    );
  });

  test("a value kept whole on its one line that reads the other way is lined up by its end", () => {
    render(
      <TableFoldedValues
        main={<span>Oct 16, 2026</span>}
        mainDirection={LEFT_TO_RIGHT}
        mainLayout={TableFoldedMainLayout.Whole}
        folded={[{ title: "Lasted", content: <span>2 ساعة</span> }]}
      />,
    );

    const main: Element = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID)
      .firstElementChild as Element;

    expect(main).toHaveAttribute("dir", "ltr");
    expect(main).toHaveClass(
      "whitespace-nowrap",
      LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
    );
  });

  test("a value that reads the page's way is drawn as it always was", () => {
    render(
      <TableFoldedValues
        main={<span>Checkout latency</span>}
        folded={[{ title: "Labels", content: <span>Production</span> }]}
      />,
    );

    const main: Element = screen.getByTestId(TABLE_FOLDED_VALUES_TEST_ID)
      .firstElementChild as Element;

    expect(main).not.toHaveAttribute("dir");
    expect(main.className).toBe(TABLE_FOLDED_MAIN_LINE_CLASS_NAME);
  });
});

interface Row extends GenericObject {
  title?: string | undefined;
  state?: string | undefined;
  severity?: string | undefined;
  acknowledgedBy?: string | undefined;
  labels?: string | undefined;
}

const TITLE: Column<Row> = {
  key: "title",
  title: "Title",
  type: FieldType.Text,
};
const STATE: Column<Row> = {
  id: "state-column",
  key: "state",
  title: "State",
  type: FieldType.Text,
};
const SEVERITY: Column<Row> = {
  key: "severity",
  title: "Severity",
  type: FieldType.Text,
  hideBelowLargeScreen: true,
  foldInto: "state-column",
};
const LABELS: Column<Row> = {
  key: "labels",
  title: "Labels",
  type: FieldType.Text,
  hideBelowLargeScreen: true,
  foldInto: "title",
};
const PAGE_FOLDED: Column<Row> = {
  key: "state",
  title: "Count",
  type: FieldType.Text,
  hideBelowLargeScreen: true,
};
const ACTIONS: Column<Row> = { title: "Actions", type: FieldType.Actions };

const COLUMNS: Columns<Row> = [
  TITLE,
  STATE,
  SEVERITY,
  LABELS,
  PAGE_FOLDED,
  ACTIONS,
];

describe("which columns a table draws, and where a folded one goes", () => {
  test("unfolded: every column, the same array, nothing folded", () => {
    const drawn: ReturnType<typeof getDrawnTableColumns<Row>> =
      getDrawnTableColumns<Row>(COLUMNS, TableFitStep.Rows);

    expect(drawn.columns).toBe(COLUMNS);
    expect(drawn.areColumnsFolded).toBe(false);
    expect(drawn.foldedColumns).toEqual([]);
  });

  test("folded: the foldable columns are left out, and those the table shows itself are listed", () => {
    const drawn: ReturnType<typeof getDrawnTableColumns<Row>> =
      getDrawnTableColumns<Row>(COLUMNS, TableFitStep.Folded);

    expect(drawn.columns).toEqual([TITLE, STATE, ACTIONS]);
    expect(drawn.areColumnsFolded).toBe(true);
    // The page's own fold (no foldInto) is the page's to show.
    expect(drawn.foldedColumns).toEqual([SEVERITY, LABELS]);
  });

  test("as cards, a column the table folds is a field of the card again; one the page shows stays folded", () => {
    const drawn: ReturnType<typeof getDrawnTableColumns<Row>> =
      getDrawnTableColumns<Row>(COLUMNS, TableFitStep.Cards);

    expect(drawn.columns).toEqual([TITLE, STATE, SEVERITY, LABELS, ACTIONS]);
    expect(drawn.areColumnsFolded).toBe(true);
    expect(drawn.foldedColumns).toEqual([]);
  });

  /*
   * Who acknowledged an incident (#21627): a column given to a list whose
   * columns filled its card folds before the others do (Column.foldsFirst).
   */
  const ACKNOWLEDGED_BY: Column<Row> = {
    key: "acknowledgedBy",
    title: "Acknowledged By",
    type: FieldType.Text,
    hideBelowLargeScreen: true,
    foldInto: "state",
    foldsFirst: true,
  };

  const WITH_ONE_MORE: Columns<Row> = [
    TITLE,
    STATE,
    SEVERITY,
    ACKNOWLEDGED_BY,
    LABELS,
    PAGE_FOLDED,
    ACTIONS,
  ];

  test("first folded: only the columns that fold first leave, and the page's own cells show nothing yet", () => {
    const drawn: ReturnType<typeof getDrawnTableColumns<Row>> =
      getDrawnTableColumns<Row>(WITH_ONE_MORE, TableFitStep.FirstFolded);

    // What the list drew before it had one more column.
    expect(drawn.columns).toEqual(COLUMNS);
    expect(drawn.foldedColumns).toEqual([ACKNOWLEDGED_BY]);
    // PAGE_FOLDED is still a column: a cell that showed it would say it twice.
    expect(drawn.areColumnsFolded).toBe(false);
  });

  test("...then with all the others, right under the value it folded into all the while", () => {
    const drawn: ReturnType<typeof getDrawnTableColumns<Row>> =
      getDrawnTableColumns<Row>(WITH_ONE_MORE, TableFitStep.Folded);

    expect(drawn.columns).toEqual([TITLE, STATE, ACTIONS]);
    expect(drawn.areColumnsFolded).toBe(true);
    expect(
      getColumnsFoldedInto<Row>({
        column: STATE,
        drawnColumns: drawn.columns,
        foldedColumns: drawn.foldedColumns,
      }),
    ).toEqual([ACKNOWLEDGED_BY, SEVERITY]);
  });

  test("...and as cards it is a field of the card, like the others", () => {
    expect(
      getDrawnTableColumns<Row>(WITH_ONE_MORE, TableFitStep.Cards).columns,
    ).toEqual([TITLE, STATE, SEVERITY, ACKNOWLEDGED_BY, LABELS, ACTIONS]);
  });

  test("a table has that step only for a column that says where it folds, beside others that fold later", () => {
    expect(getColumnsFoldingFirst<Row>(WITH_ONE_MORE)).toEqual([
      ACKNOWLEDGED_BY,
    ]);
    expect(getColumnsFoldingFirst<Row>(COLUMNS)).toEqual([]);
    // Alone, folding it first and folding them all are the same table.
    expect(
      getColumnsFoldingFirst<Row>([TITLE, STATE, ACKNOWLEDGED_BY, ACTIONS]),
    ).toEqual([]);
    // One the page's cells show has nowhere to go until they all fold.
    const shownByThePage: Column<Row> = { ...PAGE_FOLDED, foldsFirst: true };

    expect(
      getColumnsFoldingFirst<Row>([TITLE, STATE, SEVERITY, shownByThePage]),
    ).toEqual([]);
    expect(
      getDrawnTableColumns<Row>(
        [TITLE, STATE, SEVERITY, shownByThePage],
        TableFitStep.FirstFolded,
      ).columns,
    ).toEqual([TITLE, STATE, SEVERITY, shownByThePage]);
  });

  test("a folded column goes under the column it names, by id or by field", () => {
    const drawnColumns: Columns<Row> = [TITLE, STATE, ACTIONS];
    const foldedColumns: Columns<Row> = [SEVERITY, LABELS];

    expect(
      getColumnsFoldedInto<Row>({ column: STATE, drawnColumns, foldedColumns }),
    ).toEqual([SEVERITY]);
    expect(
      getColumnsFoldedInto<Row>({ column: TITLE, drawnColumns, foldedColumns }),
    ).toEqual([LABELS]);
    expect(
      getColumnsFoldedInto<Row>({
        column: ACTIONS,
        drawnColumns,
        foldedColumns,
      }),
    ).toEqual([]);
  });

  test("one whose column is not drawn goes under the row's first column, never lost", () => {
    const drawnColumns: Columns<Row> = [TITLE, ACTIONS];
    const foldedColumns: Columns<Row> = [SEVERITY, LABELS];

    expect(
      getColumnsFoldedInto<Row>({ column: TITLE, drawnColumns, foldedColumns }),
    ).toEqual([SEVERITY, LABELS]);
  });

  test("the row's buttons never hold a folded value", () => {
    const drawnColumns: Columns<Row> = [ACTIONS];

    expect(
      getColumnsFoldedInto<Row>({
        column: ACTIONS,
        drawnColumns,
        foldedColumns: [SEVERITY],
      }),
    ).toEqual([]);
  });
});
