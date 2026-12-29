import React, { FunctionComponent, ReactElement } from "react";

/*
 * THE ROOM A TABLE'S COLUMN KEEPS FOR ITS WORDS.
 *
 * The words of a cell give way down to a letter
 * (WIDGET_TABLE_NAME_LINE_CLASS_NAME, WIDGET_TABLE_TEXT_CELL_CLASS_NAME), so
 * that no name, however long, pushes the numbers out of the widget (#7524).
 * Left at that they gave way in a table that scrolls sideways anyway: on a
 * phone "fw-edge-01" and "fw-edge-02" both read "fw-edg...", and "Madrid"
 * broke into "Mad" and "rid" (#22006).
 *
 * So the words stand in this box. It writes them once more out of sight,
 * with no height, only to be as wide as they may ask for, and a column is
 * at least as wide as its widest box. A column a person sized does not ask
 * it: the box is the one its rules are for (getSizedColumnsCss).
 */
export enum TableTextRoom {
  // Rows of one line: the whole text, up to 16rem.
  Line = "Line",
  /*
   * The same beside the numbers it names, which are to stay in view: up to
   * 6rem, about 15 letters, or a third of a wider widget. The box the table
   * scrolls in says that its width is the one to go by
   * (WIDGET_TABLE_NAMES_BOX_CLASS_NAME).
   */
  Name = "Name",
  /*
   * Rows of as many lines as they take: a short text on one line - up to
   * 8rem, what a column can be sized down to - and any other no narrower
   * than its longest word, up to 16rem.
   */
  Lines = "Lines",
}

const LINE_CLASS_NAME: string =
  "before:invisible before:block before:h-0 before:overflow-hidden before:whitespace-nowrap before:content-[attr(data-text)]";
const WORD_CLASS_NAME: string =
  "after:invisible after:block after:h-0 after:overflow-hidden after:whitespace-normal after:content-[attr(data-text)]";

const ROOM_CLASS_NAMES: Readonly<Record<TableTextRoom, string>> = {
  [TableTextRoom.Line]: `${LINE_CLASS_NAME} before:max-w-[16rem]`,
  // A third with the cell's padding in it.
  [TableTextRoom.Name]: `${LINE_CLASS_NAME} before:max-w-[clamp(6rem,33cqw_-_1.5rem,16rem)]`,
  [TableTextRoom.Lines]: `${LINE_CLASS_NAME} before:max-w-[8rem] ${WORD_CLASS_NAME} after:max-w-[16rem]`,
};

export const WIDGET_TABLE_NAMES_BOX_CLASS_NAME: string =
  "[container-type:inline-size]";

export const DASHBOARD_TABLE_TEXT_ROOM_TEST_ID: string =
  "dashboard-table-text-room";

// A log's body can go on for pages: its first lines settle the width.
export const DASHBOARD_TABLE_TEXT_ROOM_MAX_LETTERS: number = 1000;

export interface ComponentProps {
  text: string;
  room: TableTextRoom;
  // The words, drawn: a box that gives way.
  children: ReactElement;
}

const DashboardTableTextRoom: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <div
      // Written by the style, so the words are on the page, and read out, once.
      data-text={props.text.slice(0, DASHBOARD_TABLE_TEXT_ROOM_MAX_LETTERS)}
      data-testid={DASHBOARD_TABLE_TEXT_ROOM_TEST_ID}
      className={ROOM_CLASS_NAMES[props.room]}
    >
      {props.children}
    </div>
  );
};

export default DashboardTableTextRoom;
