import { isEmptyValueElement } from "./TableEmptyValue";
import { TABLE_FOLDED_MAIN_ATTRIBUTE } from "./FullValueTitle";
import { TABLE_SHRINKABLE_ATTRIBUTE } from "./TableLayout";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import {
  CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "../../Utils/LineDirection";
import { ReadingDirection } from "../../../Types/ReadingDirection";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * One folded column's value, and its column's name: heard by a screen
 * reader before the value, and shown before it too where the value does
 * not say what it is by itself (a time among times: "Last match 2 hours
 * ago" under "5 minutes ago"). None for a value that says it in its own
 * words ("Created Oct 14 by Ada Lovelace").
 */
export interface TableFoldedValue {
  title?: string | undefined;
  content: React.ReactNode;
  isTitleShown?: boolean | undefined;
  /*
   * As wide as the column is without it, however long its words are: a
   * column that folds before the others (Column.foldsFirst) takes no room
   * from them here either.
   */
  isWidthTheColumns?: boolean | undefined;
}

/*
 * How the cell's own value is laid out above what is folded under it:
 *   - Line: a title, a name, a state's pill - its words onto a second line
 *     where the column is narrower than they are, and cut short with "..."
 *     only after that (TABLE_FOLDED_MAIN_LINE_CLASS_NAME).
 *   - Whole: on one line, never cut short - a date, a number
 *     (CellClassName's VALUE_KINDS_KEPT_WHOLE); the folded values wrap
 *     under it rather than widen it.
 *   - Wrap: as many lines as it needs, as its column of prose always draws
 *     it (Column.wrapContent).
 */
export enum TableFoldedMainLayout {
  Line = "line",
  Whole = "whole",
  Wrap = "wrap",
}

export interface ComponentProps {
  // The cell's own value.
  main: React.ReactNode;
  // The values of the columns folded into it (Column.foldInto).
  folded: Array<TableFoldedValue>;
  mainLayout?: TableFoldedMainLayout | undefined;
  /*
   * The way the cell's own value reads when it is not the page's way
   * (TableRow's getValueLineDirection): an English title on an Arabic page.
   */
  mainDirection?: ReadingDirection | undefined;
}

export const TABLE_FOLDED_VALUES_TEST_ID: string = "table-folded-values";

export const TABLE_FOLDED_VALUE_TEST_ID: string = "table-folded-value";

export const TABLE_FOLDED_VALUE_TITLE_TEST_ID: string = "table-folded-title";

// The break between a folded value's title and the value.
export const TABLE_FOLDED_VALUE_BREAK_TEST_ID: string = "table-folded-break";

/*
 * A title or a name above what is folded under it: on two lines before it
 * is cut short. A folded table leaves its row's title little room - 165px
 * in the incidents list at 1280px beside a side menu - and cut on one line
 * every title read "Elevated latency on pa..." (fewer letters still in
 * German), while the row beside it stood two and three lines tall with the
 * state over the severity; and in a right-to-left page an English title
 * lost its start ("...tency on payments-db"). Its words wrap from their
 * start, and what does not fit on two lines ends in "..." (the whole of it
 * under the pointer, FullValueTitle). A value laid out in boxes of its own -
 * a state over a line about it, a name beside its pill - is drawn as it
 * always is: clamped, its own second line would be hidden.
 */
export const TABLE_FOLDED_MAIN_LINE_CLASS_NAME: string =
  "min-w-0 overflow-x-clip whitespace-normal break-words [&:not(:has(>:is(div,p,ul,ol,table,[class*=flex],[class*=grid])))]:line-clamp-2";

// The cell's own value, by its layout (TableFoldedMainLayout).
export const TABLE_FOLDED_MAIN_CLASS_NAMES: Record<
  TableFoldedMainLayout,
  string
> = {
  [TableFoldedMainLayout.Line]: TABLE_FOLDED_MAIN_LINE_CLASS_NAME,
  [TableFoldedMainLayout.Whole]: "whitespace-nowrap",
  [TableFoldedMainLayout.Wrap]: "min-w-0 whitespace-normal break-words",
};

/*
 * THE CELL'S OWN VALUE, READ THE OTHER WAY FROM THE PAGE.
 *
 * A cell with values folded under it keeps the page's way: the labels,
 * owners and times under its value are the page's words. Its own value
 * may not be - an English incident title on an Arabic page. Drawn the
 * page's way, a title cut short to its two lines lost the start of its
 * second line instead of its end ("...every EU region while the payments
 * gateway"). So the value's own line reads its way (dir), and lines up as
 * the page's lines do: a title on two lines is a box as wide as its words,
 * at the page's start, whose lines run from their own start and end in
 * the whole "..." (CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME - text-end
 * would draw a clamped line's "..." past the box's end); a value kept
 * whole on its one line is aligned to its end (LINE_ALIGNED_AS_THE_PAGE).
 */
export const TABLE_FOLDED_MAIN_ALIGNED_AS_THE_PAGE_CLASS_NAMES: Record<
  TableFoldedMainLayout,
  string
> = {
  [TableFoldedMainLayout.Line]: CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  [TableFoldedMainLayout.Whole]: LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
  [TableFoldedMainLayout.Wrap]: CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME,
};

/*
 * What a cell draws while its value is still on its way (OwnersCell's
 * "Loading..."): folded under another value, it draws no line, so the rows
 * of a list do not grow by a line of "Loading..." each and shrink back as
 * the owners come in.
 */
export const TABLE_VALUE_LOADING_ATTRIBUTE: string = "data-table-loading";

/*
 * A folded column's value, on a line of its own under the cell's: a quieter
 * grey for its words (a pill or a picture keeps its own colours), and left
 * out when it has nothing to say - the quiet dash, nothing at all, or a
 * value still loading - as a phone's card leaves out an empty field. Its
 * words wrap rather than widen the column it is folded into.
 */
export const TABLE_FOLDED_VALUE_CLASS_NAME: string =
  "whitespace-normal text-gray-500 [&:has(>div>[data-testid=table-empty-value]:only-child)]:hidden [&:has(>div:empty)]:hidden [&:has(>div>[data-table-loading]:only-child)]:hidden";

/*
 * A value that never widens the column it is folded into
 * (TableFoldedValue.isWidthTheColumns). Its words count for nothing in the
 * column's width but 4rem, a short word: in German, where "Bestätigt" is a
 * narrow pill, a name under it made the State column 43px wider and the
 * alerts list scroll. They are a size smaller, so that most names still are
 * one line under the narrowest of pills, and the box is a container, so a
 * value may leave its decoration out there (AcknowledgedBy's picture).
 *
 * The 4rem are what the column is asked for, not a least width of the box:
 * a table that scrolls all the same squeezes a name's column to 51px, and a
 * box wider than its column had its words cut off mid-letter there.
 */
export const TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME: string =
  "text-xs leading-6 [container-type:inline-size] [contain-intrinsic-inline-size:4rem]";

// The column's name shown before a value that does not say what it is.
export const TABLE_FOLDED_VALUE_TITLE_CLASS_NAME: string =
  "me-1.5 text-xs font-medium text-gray-500";

// A value the cell need not draw a line for.
export const isEmptyFoldedContent: (content: React.ReactNode) => boolean = (
  content: React.ReactNode,
): boolean => {
  if (content === null || content === undefined || content === false) {
    return true;
  }

  if (typeof content === "string") {
    return content.trim() === "";
  }

  return isEmptyValueElement(content);
};

/*
 * A cell that shows, under its own value, the values of the columns folded
 * into it (TableFit, Column.foldInto): an incident's labels and owners under
 * its title, its severity under its state, how long it has lasted under when
 * it was declared - each on a line of its own, so the row keeps every value
 * while the table keeps to its card. A screen reader hears each one's
 * column name before it.
 *
 * Laid out as a box of the table's give-way - a grid of one column whose
 * lines each end in "..." of their own - so the cell can still be cut short
 * a little more when the table needs the room; a date's cell, whose date is
 * never cut short, is not one.
 */
const TableFoldedValues: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const values: Array<TableFoldedValue> = props.folded.filter(
    (value: TableFoldedValue): boolean => {
      return !isEmptyFoldedContent(value.content);
    },
  );

  if (values.length === 0) {
    return <>{props.main}</>;
  }

  const layout: TableFoldedMainLayout =
    props.mainLayout || TableFoldedMainLayout.Line;
  const isShrinkable: boolean = layout !== TableFoldedMainLayout.Whole;
  const shrinkable: Record<string, string> = isShrinkable
    ? { [TABLE_SHRINKABLE_ATTRIBUTE]: "true" }
    : {};

  return (
    <div
      className={
        isShrinkable
          ? "grid min-w-0 grid-cols-1 gap-y-1"
          : "flex flex-col gap-y-1"
      }
      data-testid={TABLE_FOLDED_VALUES_TEST_ID}
      /*
       * A box whose lines each end in "..." of their own: the table may cut
       * it short as one (useTableScrollState's getValueGiveKind).
       */
      {...shrinkable}
    >
      <div
        className={
          props.mainDirection
            ? `${TABLE_FOLDED_MAIN_CLASS_NAMES[layout]} ${TABLE_FOLDED_MAIN_ALIGNED_AS_THE_PAGE_CLASS_NAMES[layout]}`
            : TABLE_FOLDED_MAIN_CLASS_NAMES[layout]
        }
        dir={props.mainDirection}
        // What the cell's tooltip names (FullValueTitle).
        {...{ [TABLE_FOLDED_MAIN_ATTRIBUTE]: "true" }}
        {...shrinkable}
      >
        {props.main}
      </div>
      {values.map((value: TableFoldedValue, index: number): ReactElement => {
        const title: string | undefined =
          translator.translateText(value.title) || value.title;

        return (
          <div
            key={`${value.title || ""}-${index}`}
            className={`${TABLE_FOLDED_VALUE_CLASS_NAME} ${
              value.isWidthTheColumns
                ? TABLE_FOLDED_VALUE_WIDTH_THE_COLUMNS_CLASS_NAME
                : "min-w-0"
            }`}
            data-testid={TABLE_FOLDED_VALUE_TEST_ID}
            {...shrinkable}
          >
            {title && value.isTitleShown ? (
              <>
                <span
                  className={TABLE_FOLDED_VALUE_TITLE_CLASS_NAME}
                  data-testid={TABLE_FOLDED_VALUE_TITLE_TEST_ID}
                >
                  {title}
                </span>
                {/*
                 * Where the line may break: the title's margin is no space,
                 * so the title and the value's first word were one word -
                 * "WarnungUngewöhnlich" ran past a German check's Status
                 * column at 1100px, under the sticky Run Now column
                 * (#8345). The value now goes onto a line of its own where
                 * the two do not fit on one.
                 */}
                <wbr data-testid={TABLE_FOLDED_VALUE_BREAK_TEST_ID} />
              </>
            ) : title ? (
              <span className="sr-only">{title}</span>
            ) : (
              <></>
            )}
            <div className={title && value.isTitleShown ? "inline" : "min-w-0"}>
              {value.content}
            </div>
          </div>
        );
      })}
    </div>
  );
};

export default TableFoldedValues;
