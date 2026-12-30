import { LongWordHyphenation } from "../HyphenatedWords/LongWords";
import { CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME } from "../../Utils/LineDirection";

/*
 * How a table draws its header row, its rows and its cells (Table,
 * TableHeader, TableRow and the TableSkeletonRows a table shows while it
 * loads) - every ModelTable in the product, and the plain Tables beside
 * them.
 *
 * "How can we improve the UI of the model table so we make it easier for
 * people to understand and use, and make it cleaner and more modern?" - the
 * maintainer, on the Incidents list, whose "Incident Number" header broke
 * over two lines in bold black, whose every row repeated "No labels
 * attached." and "No owners.", whose cells were all a medium-weight grey,
 * and whose Duration ("10 days, 23 hours, 31 minutes") and resource names
 * pushed the table past the card's edge: the Actions column - each row's
 * View and its ⋯ - sat out of sight, to the right.
 *
 * What a table looks like now, and where each piece lives:
 *
 *   - The header row is quiet: the column names as the page writes them, in
 *     small grey type (text-xs, font-medium, gray-500) on a light band, and
 *     never broken over two lines. The column a list is sorted by is named
 *     in the reading colour with an arrow; any other sortable column shows a
 *     faint pair of arrows under the pointer.
 *   - A row's values are in the reading size (text-sm) on a 24px line
 *     (leading-6), regular weight, gray-700. A cell starts at its row's top
 *     (align-top), so a row whose resources take three lines still reads its
 *     other values on its first line, beside the first resource.
 *   - Rows are ruled off with the hairline a detail card rules its rows
 *     with (border-gray-100). A row lights up under the pointer, a row that
 *     opens its record takes the pointer's hand, and a ticked row keeps a
 *     light indigo wash.
 *   - The first cell of a row starts where the card's own text does (24px
 *     in, under the card's title), and the last cell ends as far in from the
 *     right edge. Between two columns there is 24px.
 *   - A value too long for its column is cut short with an ellipsis at
 *     20rem and shows in full under the pointer. A column of prose opts into
 *     wrapping instead (Column.wrapContent).
 *   - A table wider than its card gives way before it scrolls
 *     (useTableScrollState): its header's names may break between words
 *     (TABLE_HEADER_WRAP_ATTRIBUTE), then its long values are cut short a
 *     little more, never below 8rem (TABLE_VALUE_GIVE_ATTRIBUTE). Beside a
 *     side menu at 1280px a card is about 940px wide, and table after
 *     table - incidents, alerts, Runners, AI rules in German - ran under its
 *     sticky Actions column for a header of two words or a name 30px too
 *     long.
 *   - When the columns are wider than the card even so, the rows scroll
 *     sideways and the Actions column stays at the card's right edge, ruled
 *     off from the cells that pass under it - each row's View and ⋯ are
 *     never out of sight. When they fit, the header row stays under the
 *     page's top bar while a long page scrolls.
 *
 * Separate borders (border-separate, border-spacing-0) rather than
 * collapsed ones: a collapsed border belongs to the table's grid, not to a
 * cell, so it stays behind when a sticky cell moves, and a row's own border
 * (divide-y) is not drawn at all in the separate model. So every rule here
 * is a cell's own border.
 *
 * React-free on purpose: App's tests import it, and the skeleton rows lay
 * themselves out by the same rules as the rows they stand in for.
 */

export const TABLE_CLASS_NAME: string =
  "min-w-full border-separate border-spacing-0";

/*
 * Where a cell is in its row, counting every cell the row draws: a drag
 * grip and a select box come before the columns, and the Actions column is
 * a column.
 */
export interface TableCellPosition {
  isFirst: boolean;
  isLast: boolean;
}

/*
 * A cell's padding at the start and the end of its line: 24px at the row's
 * two ends, so the first value starts under the card's title and the last
 * one ends as far in from the card's edge; 12px everywhere else, 24px
 * between two columns. pl- and pr- are the start and the end (Tailwind's
 * left and right follow the reading direction:
 * Common/UI/Styles/TailwindReadingDirection.js), so a right-to-left row
 * keeps its 24px at both of its ends.
 */
export const TABLE_CELL_EDGE_PADDING_LEFT_CLASS_NAME: string = "pl-6";
export const TABLE_CELL_EDGE_PADDING_RIGHT_CLASS_NAME: string = "pr-6";
export const TABLE_CELL_INNER_PADDING_LEFT_CLASS_NAME: string = "pl-3";
export const TABLE_CELL_INNER_PADDING_RIGHT_CLASS_NAME: string = "pr-3";

export const getTableCellPaddingClassName: (
  position: TableCellPosition,
) => string = (position: TableCellPosition): string => {
  return [
    position.isFirst
      ? TABLE_CELL_EDGE_PADDING_LEFT_CLASS_NAME
      : TABLE_CELL_INNER_PADDING_LEFT_CLASS_NAME,
    position.isLast
      ? TABLE_CELL_EDGE_PADDING_RIGHT_CLASS_NAME
      : TABLE_CELL_INNER_PADDING_RIGHT_CLASS_NAME,
  ].join(" ");
};

/*
 * A header cell (<th>): the band, ruled above and below, its text small,
 * grey and on one line. Its padding is on what it holds - the sort button
 * takes the whole cell, so the whole cell sorts.
 */
export const TABLE_HEADER_CELL_CLASS_NAME: string =
  "border-y border-gray-200 bg-gray-50 p-0 text-left align-middle text-xs font-medium text-gray-500";

/*
 * What a header cell holds: the column's name (and its sort arrow, and its
 * (i)) on one line. "Incident Number" broke over two lines in bold black,
 * the header row twice as tall as it needed to be.
 */
export const TABLE_HEADER_CONTENT_CLASS_NAME: string =
  "flex w-full items-center gap-1 whitespace-nowrap py-2.5 [[data-density=compact]_&]:py-2";

/*
 * ...unless the table would otherwise run past its card: then the table
 * carries TABLE_HEADER_WRAP_ATTRIBUTE (useTableScrollState) and a name
 * breaks between its words, never inside one - "Project / Default" over a
 * column of ticks rather than the rows scrolling sideways under the sticky
 * Actions column. A header wider than every value under it was the column's
 * width: "Poll Interval (Minutes)" over "5", "Übereinstimmungskriterien"
 * beside it in German.
 */
export const TABLE_HEADER_WRAP_ATTRIBUTE: string = "data-wrap-headers";

export const TABLE_HEADER_CONTENT_WRAP_CLASS_NAME: string =
  "[[data-wrap-headers=true]_&]:whitespace-normal";

/*
 * ...and a long word in the reader's language - a German compound,
 * "Warnungsnummer" (Alert Number) - breaks where its language hyphenates
 * it, with a hyphen: one word of 14 letters set the column's width over
 * values a third as wide ("ALT-10"), and in German at 1280px beside the
 * side menu the alerts list ran past its card, or its state pills were cut
 * to "E." to make room. Only a word of TABLE_HEADER_HYPHENATED_WORD_LENGTH
 * letters or more, each in a span of its own (HyphenatedWords), and five
 * letters at least either side of the hyphen: Firefox and Safari hyphenate
 * whatever word ends a line, where the shorter words of a name wrap whole
 * ("Betroffene / Ressourcen"). A name left in English is never hyphenated:
 * the page says lang="en", and English names were written to fit. Only
 * while the header row wraps: on one line, nothing breaks.
 */
export const TABLE_HEADER_HYPHENATED_WORD_LENGTH: number = 12;

export const TABLE_HEADER_LONG_WORD_CLASS_NAME: string =
  "hyphens-auto [hyphenate-limit-chars:12_5_5] [-webkit-hyphenate-limit-before:5] [-webkit-hyphenate-limit-after:5]";

export const TABLE_HEADER_LONG_WORDS: LongWordHyphenation = {
  minimumWordLength: TABLE_HEADER_HYPHENATED_WORD_LENGTH,
  longWordClassName: TABLE_HEADER_LONG_WORD_CLASS_NAME,
};

/*
 * ...and a name in Japanese or Chinese, which put no spaces between words,
 * may break after any character: to make room for two more columns,
 * "レスポンスタイム" (Response Time) stood eight lines tall over a column of
 * dashes. While the table draws a column that folds rather than that
 * (Column.foldsBeforeNamesBreak), a name keeps at least five characters to a
 * line, and one of six or fewer stays whole: its last character would stand
 * on a line alone. Not in any other table: one with nothing left to fold
 * would scroll its rows sideways for it. A character of these scripts is as
 * wide as two Latin letters. On one line neither class changes anything:
 * the name is wider than that.
 */
const TABLE_HEADER_UNSPACED_CHARACTER: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー]/u;

const TABLE_HEADER_UNSPACED_WHOLE_NAME_LENGTH: number = 6;

export const TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME: string =
  "whitespace-nowrap";

export const TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME: string =
  "min-w-[5.25em]";

export const getTableHeaderUnspacedNameClassName: (name: string) => string = (
  name: string,
): string => {
  let width: number = 0;
  let isUnspaced: boolean = false;

  for (const character of name) {
    const isWide: boolean = TABLE_HEADER_UNSPACED_CHARACTER.test(character);

    isUnspaced = isUnspaced || isWide;
    width += isWide ? 1 : 0.5;
  }

  if (!isUnspaced) {
    return "";
  }

  return width <= TABLE_HEADER_UNSPACED_WHOLE_NAME_LENGTH
    ? TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME
    : TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME;
};

/*
 * The header row stays under the page's top bar (MasterPage publishes its
 * height as --app-header-height) while a long page scrolls - only while the
 * table is as wide as the card: when its rows scroll sideways the table is a
 * scroll box of its own, and a header stuck to the page could not scroll
 * with them (see useTableScrollState).
 */
export const TABLE_STICKY_HEADER_TOP_CLASS_NAME: string =
  "top-[var(--app-header-height,0px)]";

export const TABLE_STICKY_HEADER_CELL_CLASS_NAME: string = `sticky ${TABLE_STICKY_HEADER_TOP_CLASS_NAME} z-[2]`;

// A sortable column's name: the whole cell is the button.
export const TABLE_SORT_BUTTON_CLASS_NAME: string =
  "group/sort cursor-pointer text-left font-medium transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500";

/*
 * The column the list is sorted by: its name in the reading colour. Any
 * other sortable column's name is the band's grey until it is pointed at.
 */
export const TABLE_SORTED_COLUMN_CLASS_NAME: string = "text-gray-900";

export const TABLE_UNSORTED_COLUMN_CLASS_NAME: string =
  "text-gray-500 hover:text-gray-900";

// The arrow beside the sorted column's name.
export const TABLE_SORT_ARROW_CLASS_NAME: string =
  "h-3.5 w-3.5 flex-none text-gray-700";

/*
 * The faint pair of arrows a sortable column shows under the pointer, so a
 * header that can sort says so before it is clicked.
 */
export const TABLE_SORT_HINT_CLASS_NAME: string =
  "h-3.5 w-3.5 flex-none text-gray-400 opacity-0 transition-opacity duration-150 group-hover/sort:opacity-100 group-focus-visible/sort:opacity-100";

/*
 * A row (<tr>): white, so the cells that stick at its end (bg-inherit) are
 * as opaque as the row they belong to; lit under the pointer. A row that is
 * ticked keeps a light indigo wash, and does not flash grey under the
 * pointer.
 */
export const TABLE_ROW_CLASS_NAME: string =
  "bg-white transition-colors duration-150 hover:bg-gray-50";

export const TABLE_SELECTED_ROW_CLASS_NAME: string =
  "bg-indigo-50 transition-colors duration-150";

/*
 * The row the keyboard is on (j/k navigation): a quiet tint and an inset
 * indigo ring, replacing bg-white so the dark theme's !important bg-white rule
 * never masks it. A row that is both bulk-selected and keyboard-active keeps
 * its opaque indigo wash and adds only the ring.
 */
export const TABLE_ACTIVE_ROW_CLASS_NAME: string =
  "bg-gray-50 ring-1 ring-inset ring-indigo-300 transition-colors duration-150";

export const TABLE_ACTIVE_SELECTED_ROW_CLASS_NAME: string =
  "ring-1 ring-inset ring-indigo-300";

// A row that opens its record when it is clicked.
export const TABLE_CLICKABLE_ROW_CLASS_NAME: string = "cursor-pointer";

/*
 * A body cell (<td>): the reading size on a 24px line - 12px above and
 * below it, or 8px in a table whose person likes compact rows
 * (TableDensity: the table carries data-density="compact").
 */
export const TABLE_DENSITY_COMPACT_ROW_CLASS_NAME: string =
  "[[data-density=compact]_&]:py-2";

export const TABLE_BODY_CELL_CLASS_NAME: string = `py-3 ${TABLE_DENSITY_COMPACT_ROW_CLASS_NAME} align-top text-sm leading-6`;

/*
 * Its words: regular weight, gray-700 - the values were all a medium-weight
 * gray-500, names and dates alike, so nothing in a row stood out and
 * nothing read as plain text.
 */
export const TABLE_CELL_TEXT_CLASS_NAME: string = "font-normal text-gray-700";

/*
 * The row's first column - in almost every list the record's name - in the
 * reading colour and a step heavier, so the eye finds each row by it, as a
 * list in Linear or Vercel leads with its name.
 */
export const TABLE_PRIMARY_CELL_TEXT_CLASS_NAME: string =
  "font-medium text-gray-900";

/*
 * The hairline under a row. Left off the last row: the footer's own rule
 * is right under it.
 */
export const TABLE_ROW_RULE_CLASS_NAME: string = "border-b border-gray-100";

/*
 * A row's note (Table's getRowNote): a line about the row drawn across its
 * whole width, under its cells - OneUptime AI's verdict on a finding and
 * why, a suggestion's reason - where a column was too narrow to hold a
 * sentence (#6105, #10372). It starts where the row's first value does,
 * sits close under the row, and takes the row's hairline under it. On a
 * phone's card it sits above the card's buttons.
 */
export const TABLE_ROW_NOTE_CELL_CLASS_NAME: string =
  "pb-3 pt-0 [[data-density=compact]_&]:pb-2 align-top text-sm leading-6 whitespace-normal break-words font-normal text-gray-700";

export const TABLE_CARD_ROW_NOTE_CLASS_NAME: string =
  "[@container(min-width:30rem)]:col-span-2 min-w-0 whitespace-normal break-words text-sm leading-6 text-gray-700";

// The rows of a row with a note, lit together under the pointer.
export const TABLE_ROW_LIT_CLASS_NAME: string = "bg-gray-50";

export const TABLE_ROW_NOTE_TEST_ID: string = "table-row-note";

/*
 * The cells before the columns: a drag grip (28px tall, so 10px above and
 * below it make the row's 48px) and a select box (on the row's 24px line).
 */
export const TABLE_DRAG_HANDLE_CELL_CLASS_NAME: string =
  "w-px whitespace-nowrap py-2.5 [[data-density=compact]_&]:py-1.5 align-top";

export const TABLE_SELECT_CELL_CLASS_NAME: string = `w-px whitespace-nowrap py-3 ${TABLE_DENSITY_COMPACT_ROW_CLASS_NAME} align-top`;

/*
 * The header's select-all box, on the band's 36px: its 24px line, 6px above
 * and below.
 */
export const TABLE_HEADER_SELECT_CELL_CLASS_NAME: string =
  "w-px whitespace-nowrap py-1.5 [[data-density=compact]_&]:py-1";

/*
 * The Actions column (a row's View and ⋯). Its header cell keeps the band's
 * colour; a row's cell takes its row's (bg-inherit), so it is as opaque as
 * the row - white, lit under the pointer, washed when ticked.
 *
 * It sticks at the table's end edge - the right, or the left on a page that
 * reads right to left, where right-0 and border-l follow the reading
 * direction (TailwindReadingDirection.js) - and only matters when the rows
 * scroll sideways: then the cells passing under it are cut off by a rule
 * and a soft shadow on its start side (TABLE_STUCK_END_CELL_CLASS_NAME), so
 * the row's View and ⋯ are always in sight.
 */
export const TABLE_STICKY_END_HEADER_CELL_CLASS_NAME: string =
  "sticky right-0 z-[3]";

export const TABLE_STICKY_END_BODY_CELL_CLASS_NAME: string =
  "sticky right-0 z-[1] bg-inherit";

/*
 * A shadow does not follow the reading direction by itself: right to left
 * it falls the other way, over the cells to the column's right (and its
 * dark theme twin in Theme.css too).
 */
export const TABLE_STUCK_END_SHADOW_RIGHT_TO_LEFT_CLASS_NAME: string =
  "[&:dir(rtl)]:shadow-[8px_0_12px_-10px_rgba(15,23,42,0.18)]";

export const TABLE_STUCK_END_CELL_CLASS_NAME: string = `border-l border-gray-200 shadow-[-8px_0_12px_-10px_rgba(15,23,42,0.18)] ${TABLE_STUCK_END_SHADOW_RIGHT_TO_LEFT_CLASS_NAME}`;

/*
 * The cell at the end of each row of a table whose columns a person sized
 * (Table/ColumnResize) and that has no Actions column. A table that fits
 * its card gives the room its columns leave to the ones with no width of
 * their own first - this empty one among them, when every column is sized
 * - so a column made narrower is that narrow, the spare room left at the
 * row's end. Without it the room went back to the sized columns, and
 * narrowing the last of them did nothing. The header's keeps the band's
 * look, a row's the hairline under it.
 */
export const TABLE_END_FILLER_HEADER_CELL_CLASS_NAME: string =
  "border-y border-gray-200 bg-gray-50 p-0 align-middle";

export const TABLE_END_FILLER_BODY_CELL_CLASS_NAME: string = "p-0";

// The filler's test id, for the suites that count a row's cells.
export const TABLE_END_FILLER_TEST_ID: string = "table-end-filler";

/*
 * Reset column widths, at the header row's end - in the Actions column's
 * header, or the filler's - for a table whose card has no ⋯ to keep it in
 * (a table drawn outside a card, or in one with no options): a quiet icon
 * button, there only while a column is sized - and, like the columns'
 * edges, shown only while the pointer is over the header row or the
 * keyboard is in it (always on a touch screen, which has no pointer to
 * hover with). A table someone sized once and reads every day keeps its
 * header as calm as the product draws it, not an undo arrow for good.
 */
export const TABLE_RESET_COLUMN_WIDTHS_BUTTON_CLASS_NAME: string =
  "inline-flex h-6 w-6 flex-none items-center justify-center rounded text-gray-400 opacity-0 transition duration-150 hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:opacity-100 [thead:hover_&]:opacity-100 [thead:focus-within_&]:opacity-100 [@media(pointer:coarse)]:opacity-100";

// The filler's header holds it with the room a cell's end has.
export const TABLE_END_FILLER_CONTENT_CLASS_NAME: string =
  "flex items-center justify-end py-1.5 [[data-density=compact]_&]:py-1 pl-3 pr-6";

/*
 * ...and the last header cell of a table a page draws itself
 * (ResizableHeaderCell), which has no filler: the column's name as it was,
 * taking the room, and the reset after it, at the row's end - clear of the
 * column's edge, which takes the cell's last 12px (24px on a touch screen)
 * whatever padding the page gave the cell.
 */
export const RESIZABLE_HEADER_RESET_ROW_CLASS_NAME: string =
  "flex items-center gap-2 pr-3 [@media(pointer:coarse)]:pr-6";

export const RESIZABLE_HEADER_RESET_CONTENT_CLASS_NAME: string =
  "min-w-0 flex-1";

/*
 * ...unless that column's name is drawn at its end, over a column of
 * numbers (text-right): there the reset is before the name, which keeps
 * its place over its values. After it, the name was pushed in by the
 * button's width and the edge's room, and "Cache hit" stood about 45px
 * short of the "1.0%" under it.
 */
export const RESIZABLE_HEADER_RESET_END_ROW_CLASS_NAME: string =
  "flex items-center justify-end gap-2";

export const RESIZABLE_HEADER_RESET_END_CONTENT_CLASS_NAME: string = "min-w-0";

// A header cell's classes that draw its name at the cell's end.
const END_ALIGNED_HEADER_CLASS_NAMES: ReadonlyArray<string> = [
  "text-right",
  "text-end",
];

export const isEndAlignedHeaderCell: (
  className: string | undefined,
) => boolean = (className: string | undefined): boolean => {
  return (className || "").split(" ").some((token: string): boolean => {
    return END_ALIGNED_HEADER_CLASS_NAMES.includes(token.trim());
  });
};

/*
 * The 30px row button and ⋯ sit centred on the row's 24px line: 3px above
 * and below it are taken back, so a row of one line is 48px tall with or
 * without its buttons. leading-none: the ⋯'s box would otherwise add the
 * cell's line spacing under its button, and stand 2px taller than it.
 */
export const TABLE_ACTIONS_CONTENT_CLASS_NAME: string =
  "-my-[3px] leading-none";

/*
 * How wide a one-line value may grow before it is cut short with an
 * ellipsis. A name, a title, a resource or a URL used to widen its column to
 * the whole value - one long status page name made a table 1400px wide in a
 * 1200px card, its Actions column out of sight.
 *
 * The cap is a fixed length, not a share of the table: a table cell's width
 * is worked out from its content's, and a percentage of a width that is not
 * known yet does not hold anything back. It is always drawn together with
 * the clip and the ellipsis (TABLE_CELL_TRUNCATE_CLASS_NAMES): a cap on a
 * line that does not wrap, without a clip, is how a sentence came to be
 * painted over the cells beside it (OneUptime issue #3585).
 *
 * overflow-x-clip rather than overflow-hidden: a clip in one direction
 * leaves the other alone, so a pill's ring, an avatar lifted under the
 * pointer and a focus ring above and below a link still show.
 */
export const TABLE_CELL_MAX_WIDTH_CLASS_NAME: string = "max-w-[20rem]";

/*
 * A record's link (a monitor, a host, a cluster - MonitorElement and its
 * siblings) draws its name alone in a flex row: <span class="flex">
 * name</span>. No ellipsis reaches the text of a flex row, so a long name
 * was cut off mid-letter at the cell's edge. In a table's cell that row is
 * laid out as a line of text instead, and the name ends in "...". Matched
 * on that exact class, so a flex row of any other shape is left alone -
 * among them the same link with its kind's icon (the Dashboard's
 * RecordLinkName), whose name is a line of its own beside the icon that
 * reads its own way and draws its own "...": laid out as the cell's line,
 * an English name on an Arabic page was cut at its start.
 */
export const TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES: string =
  "[&_span[class=flex]]:inline [&_span[class=flex]>div]:inline-block [&_span[class=flex]>div]:align-middle";

/*
 * A one-line value's parts on the row's 24px line. A page that draws its
 * value as <span className="text-sm ...">router</span> - a key in a mono
 * font, a count, a status word, some thirty columns - brings text-sm's 20px
 * line with it, and set at the top of the row's 24px line its words stood
 * 2px above the values beside them. Its line is the row's again; a part
 * laid out as a box of its own (a pill, a label, an avatar: inline-flex,
 * inline-block) keeps its own height.
 */
export const TABLE_CELL_PART_LINE_CLASS_NAME: string =
  "[&>:is(span,p,div,a):not([class*=inline-])]:leading-6";

/*
 * ROOM FOR A FOCUSED RESOURCE'S RING AT ITS SIDES (#6862).
 *
 * A list in a cell (TableColumnListComponent: a row's Affected Resources,
 * monitors, teams) keeps each item to its line, clipped sideways
 * (TABLE_LIST_ITEM_CLASS_NAME), and a resource's link starts flush with its
 * item's start, its icon first. Tabbed onto, the link's ring is drawn just
 * outside it, and the item's clip cut the ring's start side off - the left
 * on an English page, the right on a Persian one - and both sides of a
 * name long enough to fill the column. The cell's value box clipped there
 * too, so mending the item alone would not do.
 *
 * So an item clips a ring's width (3px) outside its words: padded by it,
 * and pulled back out by as much (a negative margin), so its words, its
 * "..." and the room it takes in its column stay exactly where they were;
 * only the clip's edges move out. And the value box of a cell that holds a
 * list (TABLE_LIST_ATTRIBUTE) leaves the clip to the items, which each cut
 * their own line short: clipped at its own edges, it cut the room the
 * items keep for the ring off again.
 */
export const TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME: string =
  "-mx-[3px] px-[3px]";

// On a list's own element in a table's cell: its items clip themselves.
export const TABLE_LIST_ATTRIBUTE: string = "data-table-list";

export const TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME: string =
  "[&:has(>[data-table-list])]:overflow-x-visible";

export const TABLE_CELL_TRUNCATE_CLASS_NAMES: string = `overflow-x-clip text-ellipsis ${TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME} ${TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES} ${TABLE_CELL_PART_LINE_CLASS_NAME}`;

/*
 * The narrowest a column of prose (Column.wrapContent) is drawn. When the
 * columns are wider than the card, a table gives every column the least
 * room its content can take - for a sentence that wraps, its longest word -
 * and a description stood two words wide, five lines tall. 10rem is no
 * wider than the narrowest cap a page gives such a column (max-w-48).
 */
export const TABLE_WRAP_CELL_MIN_WIDTH_CLASS_NAME: string = "min-w-[10rem]";

/*
 * What a cell holds sits at the top of the row's 24px line: a pill (23px)
 * or an avatar set on the text's baseline pushed the line a pixel or two
 * taller, and every row with one stood taller than the rows without.
 */
export const TABLE_CELL_CONTENT_ALIGN_CLASS_NAME: string = "[&>*]:align-top";

/*
 * The box a column of prose (Column.wrapContent) draws its value in when
 * the value reads the other way from the page - an English description on
 * an Arabic page (TableRow's lineDirection), with that dir. The cell's own
 * box keeps the page's way, its cap and its floor; this one is as wide as
 * the value's words, so a short value still starts where the column's
 * other values do, and a long one wraps with each line from its own start
 * (CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME). Aligned to its end
 * instead, as a one-line value is, every line of it lined up on the right.
 * What it holds keeps to the top of its line, as a cell's content does.
 */
export const TABLE_WRAP_CELL_OTHER_WAY_LINE_CLASS_NAME: string = `${CLAMPED_LINES_ALIGNED_AS_THE_PAGE_CLASS_NAME} ${TABLE_CELL_CONTENT_ALIGN_CLASS_NAME}`;

/*
 * The value of a row's name - its first column, drawn as a line of text -
 * while its table fits its card (data-fill="true", set on the value by
 * useTableScrollState): it loses the 20rem cap and may break anywhere for
 * the table's measuring - so its column claims the room the whole name
 * would take, and gives way where the room runs out - while only its first
 * line is shown, ending in an ellipsis where it is cut short. So a long
 * name uses the room its row has and is cut short only where its column
 * ends, never at 20rem with half the row empty; and a column of prose
 * beside it keeps its share. A long name gives way before the table
 * scrolls sideways - down to 10rem, the floor a column of prose has; when
 * even that does not fit, the rows scroll and the name keeps its 20rem cap,
 * since the table is wider than the card anyway.
 *
 * Its line breaks between any two letters (break-all), not only between
 * words: the first line runs to the column's end and the ellipsis comes
 * where the room does, as on any value cut short with one. Breaking between
 * words only ended "grace@acme-commerce.example" as "grace@acme-..." and
 * "Customer-Facing Checkout API" as "Customer-Facing..." in a column with
 * room for twice the words, each row cut at a different width.
 *
 * A line read right to left breaks between words
 * (TABLE_RIGHT_TO_LEFT_LINE_BREAKS).
 */
export const TABLE_PRIMARY_FILL_CONTENT_CLASS_NAME: string =
  "data-[fill=true]:max-w-none data-[fill=true]:min-w-[10rem] data-[fill=true]:whitespace-normal data-[fill=true]:break-all data-[fill=true]:[&:dir(rtl)]:[word-break:normal] data-[fill=true]:[&:dir(rtl)]:[overflow-wrap:anywhere] data-[fill=true]:line-clamp-1";

/*
 * How a line read right to left breaks, where a line read left to right
 * breaks between any two letters (break-all): between words, and inside a
 * word only when the word alone is wider than the line (overflow-wrap:
 * anywhere, which still lets its column give way down to its floor).
 * Arabic and Persian join a word's letters: a word broken between two of
 * them is drawn in other letter forms, and Chrome then drew a one-line
 * clamp's "..." over the middle of the line - "خدمة تسجيل الدخول
 * للمستخدمين في المملكة العربية" was cut short to "...في المملكةلعربي...",
 * its space and a letter gone. The line's own way is read by :dir(), so
 * an English name on an Arabic page (dir="ltr", LineDirection) still runs
 * to its column's end.
 */
export const TABLE_RIGHT_TO_LEFT_LINE_BREAKS: ReadonlyArray<string> = [
  "[&:dir(rtl)]:[word-break:normal]",
  "[&:dir(rtl)]:[overflow-wrap:anywhere]",
];

/*
 * The least a name set free is cut short to: 10rem
 * (TABLE_PRIMARY_FILL_CONTENT_CLASS_NAME's min-w-[10rem]). A name no wider
 * than that is never set free (useTableScrollState): it has nothing to
 * give, and the floor would only widen its column - "Checkout API" stood
 * in a 10rem column while the person on call beside it was cut short to
 * "ada@acme-co...", and the postmortem rules ran 20px past their card in
 * German.
 */
export const TABLE_NAME_FILL_FLOOR_IN_PX: number = 160;

/*
 * A value that may be cut short a little more when its table would
 * otherwise run past its card (useTableScrollState marks it with
 * TABLE_VALUE_GIVE_ATTRIBUTE). Only a value wider than the floor is cut
 * short, never below it, and the table then shares out the room it has:
 * each value keeps as much of itself as the others leave it, and shows the
 * rest under the pointer (FullValueTitle). A value of a line of text ("line")
 * wraps anywhere for the table's measuring and shows only its first line,
 * which runs to the column's end, as a row's name does (break-all, see
 * TABLE_PRIMARY_FILL_CONTENT_CLASS_NAME); a list or a pill ("box" -
 * TableColumnListComponent, Pill, each of whose items ends in "..." of its
 * own) is laid out in a grid of one column that it shrinks in. Dates,
 * numbers, ticks and colours are never cut short, and a column a page sized
 * itself keeps its size.
 */
export const TABLE_VALUE_ATTRIBUTE: string = "data-table-value";

export const TABLE_VALUE_GIVE_ATTRIBUTE: string = "data-give";

// The least a value is cut short to: 8rem.
export const TABLE_VALUE_GIVE_FLOOR_IN_PX: number = 128;

/*
 * How far past its box a table may run with everything given way and still
 * be drawn given way, its rows scrolling the rest: up to 2rem, the end of
 * one value under the row's buttons. A table further past its box than that
 * scrolls as it was, every value whole and its header on one line - it has
 * the scroll's room to show them in - and in a box narrower than 48rem it
 * is drawn as cards instead (TableFit). In German at 1280px the alerts list
 * was 19px past its card given way, and 147px past it drawn whole. A box of
 * 48rem or more, which has no cards to turn to, keeps a table given way up
 * to 8rem past it (TableFit's TABLE_WIDE_BOX_NEARLY_FITS_WITHIN_IN_PX).
 */
export const TABLE_NEARLY_FITS_WITHIN_IN_PX: number = 32;

/*
 * What the rows of a table say of themselves - a custom property only
 * their own class sets - so the table's measuring can tell whether the
 * page has written the rules they are drawn by (useTableScrollState's
 * areRowRulesDrawn). Its loading placeholders never carry it: on a page's
 * first list the commit that draws the first rows draws it first, and the
 * Dashboard's Tailwind runtime writes its rule, with every other class new
 * in that commit, only after it.
 */
export const TABLE_ROWS_DRAWN_PROPERTY: string = "--ou-table-rows-drawn";

export const TABLE_ROWS_DRAWN_CLASS_NAME: string = "[--ou-table-rows-drawn:1]";

export const TABLE_VALUE_GIVE_CLASS_NAME: string = [
  // Right to left, between words (TABLE_RIGHT_TO_LEFT_LINE_BREAKS).
  "data-[give=line]:min-w-[8rem] data-[give=line]:whitespace-normal data-[give=line]:break-all data-[give=line]:[&:dir(rtl)]:[word-break:normal] data-[give=line]:[&:dir(rtl)]:[overflow-wrap:anywhere] data-[give=line]:line-clamp-1",
  "data-[give=box]:grid data-[give=box]:min-w-[8rem] data-[give=box]:grid-cols-1 data-[give=box]:justify-items-start [&[data-give=box]>*]:min-w-0 [&[data-give=box]>*]:max-w-full",
].join(" ");

/*
 * A value held whole while its table has the room for it (useTableScrollState's
 * keepWholeWhatFits): a value whose part ends in "..." of its own - a
 * person's name beside their picture - was cut short whenever a column of
 * prose beside it was long, the table sharing its room by how long each
 * column's values are. Held at its whole width by a class rather than by its
 * own style: a column a person sized (ColumnResize) says min-width: 0 to its
 * values, and is obeyed.
 */
export const TABLE_VALUE_WHOLE_ATTRIBUTE: string = "data-whole";

export const TABLE_VALUE_WHOLE_WIDTH_PROPERTY: string =
  "--ou-table-whole-width";

export const TABLE_VALUE_WHOLE_CLASS_NAME: string =
  "data-[whole=true]:min-w-[var(--ou-table-whole-width)]";

/*
 * What a list or a pill carries to say its words end in "..." of their own
 * where its box ends, so a value made only of such parts can be cut short
 * as a box (TABLE_VALUE_GIVE_CLASS_NAME).
 */
export const TABLE_SHRINKABLE_ATTRIBUTE: string = "data-table-shrinks";

/*
 * Whether a column's own content classes already name a width cap - a page
 * that measured its columns (McpServer's "max-w-[10rem] 2xl:max-w-[18rem]").
 * Two max-w-* utilities on one element are resolved by the stylesheet's
 * order, not the order they are written in, so the table's own cap is left
 * off and the page's is kept.
 */
export const hasMaxWidthClassName: (
  className: string | undefined,
) => boolean = (className: string | undefined): boolean => {
  return namesUtility(className, "max-w-");
};

/*
 * And whether they name a floor of their own - the On-Call logs' "Triggered
 * By" title, never narrower than 12rem beside the side menu. Two min-w-*
 * utilities on one element are resolved the same way, so the table's own
 * 10rem floor for a column of prose is left off and the page's is kept.
 */
export const hasMinWidthClassName: (
  className: string | undefined,
) => boolean = (className: string | undefined): boolean => {
  return namesUtility(className, "min-w-");
};

// Whether a class string holds a utility of this kind, under any variant.
function namesUtility(className: string | undefined, prefix: string): boolean {
  if (!className) {
    return false;
  }

  return className.split(" ").some((token: string): boolean => {
    const utility: string = token.slice(token.lastIndexOf(":") + 1);

    return utility.startsWith(prefix);
  });
}

/*
 * One item of a list in a cell (TableColumnListComponent - a row's
 * resources, monitors or teams): on its own line, cut short with an
 * ellipsis when it is wider than the column - a record's link laid out as
 * a line of text, so its name ends in "..." rather than mid-letter
 * (TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES). A resource's link with its
 * icon keeps to the item's one line too, its name cut short at its own
 * end by a line of its own (the Dashboard's RecordLinkName).
 *
 * Clipped across only (overflow-x-clip, not truncate's overflow-hidden),
 * as a cell's value is (TABLE_CELL_TRUNCATE_CLASS_NAMES): a link's focus
 * ring shows above and below it. A resource's icon and name are a box as
 * tall as the item's line, and an item clipped all round would hide the
 * whole of its ring - a keyboard could not see which resource it was on.
 * Still a box of its own for what it holds (flow-root), as overflow-hidden
 * made it: a clip does not, and the margins of a block inside an item
 * would run out through it into the next item's.
 *
 * And clipped a ring's width outside its words, so the ring shows at its
 * sides too (TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME).
 */
export const TABLE_LIST_ITEM_CLASS_NAME: string = `flow-root overflow-x-clip text-ellipsis whitespace-nowrap ${TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME} ${TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES}`;

/*
 * The same item in a field of a phone's card (TableCardContext): the card
 * gives it the screen's width and no pointer shows a name cut short in
 * full, so a long name runs onto the next line beside its icon, as in a
 * detail card. On the alerts list, whose Affected Resources is the one
 * place a row names its monitor, a phone read "oneuptime-test - High Node
 * Memory Utili..." and no more. A name with no place to break (a host's
 * address) breaks anywhere rather than push the card past the screen's
 * edge.
 */
export const TABLE_CARD_LIST_ITEM_CLASS_NAME: string =
  "[overflow-wrap:anywhere]";

/*
 * On a phone a row is a card: the column names over their values, as a
 * detail card writes its fields (the same quiet name, the same reading
 * value), with the row's controls at its top.
 *
 * The rows run to the card's edges there too (TABLE_SCROLL_BOX_CLASS_NAME),
 * their rules and a ticked row's wash across the whole card, and their text
 * starts where the card's own does: 20px in, the card's padding on a phone.
 * They were inset another 16px inside the card's padding - a list in a box,
 * its names 16px right of the card's title and filters, and 32px narrower.
 */
export const TABLE_MOBILE_ROW_CLASS_NAME: string =
  "bg-white px-5 py-4 transition-colors duration-150";

/*
 * A ticked card: its light indigo wash in place of the white, not on top
 * of it - in the dark theme bg-white is painted with !important, and the
 * wash written beside it never showed.
 */
export const TABLE_MOBILE_SELECTED_ROW_CLASS_NAME: string =
  "bg-indigo-50 px-5 py-4 transition-colors duration-150";

export const TABLE_MOBILE_ACTIVE_ROW_CLASS_NAME: string =
  "bg-gray-50 px-5 py-4 ring-1 ring-inset ring-indigo-300 transition-colors duration-150";

/*
 * The cards' list: ruled off one from the next, and the box its cards read
 * their width from (a container): a card as wide as a phone lists its
 * fields one under another; one from 30rem - a tablet's, or a box too
 * narrow for the rows beside a side menu (TableFit) - lays them out two to
 * a line, so a 560px card is not a column of fields down its left half.
 */
export const TABLE_CARDS_CLASS_NAME: string =
  "divide-y divide-gray-100 bg-white [container-type:inline-size]";

export const TABLE_CARD_FIELDS_CLASS_NAME: string =
  "space-y-2.5 [@container(min-width:30rem)]:grid [@container(min-width:30rem)]:grid-cols-2 [@container(min-width:30rem)]:gap-x-6 [@container(min-width:30rem)]:gap-y-3 [@container(min-width:30rem)]:space-y-0";

/*
 * The band over a list's cards (TableCardsHeader), where the header row is
 * over its rows: the same light band and quiet grey words, ruled above and
 * below, as tall as the header row (36px) - the select-all box at its
 * start, the order the list is in at its end. While cards are ticked, its
 * line after the box is the table's Bulk Actions (BulkUpdateForm's Row),
 * whose button is 30px tall: inside the rules, 2px above and below it keep
 * the band 36px, so ticking the first card moves nothing.
 */
export const TABLE_CARDS_HEADER_CLASS_NAME: string =
  "flex min-h-[2.25rem] items-center justify-between gap-3 border-y border-gray-200 bg-gray-50 px-5 py-0.5 text-xs text-gray-500";

// Where the band draws the Bulk Actions line, after its box.
export const TABLE_CARDS_BULK_LINE_CLASS_NAME: string = "flex min-w-0 flex-1";

/*
 * Where the band's box sits: level with the band's first line, the 30px
 * inside its rules and padding that Bulk Actions takes - when the Bulk
 * Actions line wraps (a phone's offer of every match takes a line of its
 * own) the box stays beside the count.
 */
export const TABLE_CARDS_BOX_SLOT_CLASS_NAME: string =
  "flex h-[1.875rem] flex-none items-center self-start";

// "Sorted by Declared ↓": quiet until it is pointed at, as a header's name.
export const TABLE_CARDS_SORT_BUTTON_CLASS_NAME: string =
  "-mr-1.5 inline-flex min-w-0 items-center gap-1.5 rounded px-1.5 py-1 text-xs font-medium text-gray-500 transition-colors duration-150 hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

/*
 * A card with controls - a drag grip, a select box - draws them at the start
 * of its first line, beside its name, centred on the name's 24px line: a
 * line of their own above the fields was the card's tallest empty space.
 * They float there, so on a phone's card only the name's line is beside
 * them and the fields under it keep the card's whole width; a wide card's
 * fields, two to a line, line up after them. A select box's label, which a
 * row's has none of (its name is its aria-label), takes no room: its empty
 * place put the name 24px from the box, twice the room the controls keep.
 */
export const TABLE_CARD_BODY_WITH_CONTROLS_CLASS_NAME: string = "flow-root";

export const TABLE_CARD_CONTROLS_CLASS_NAME: string =
  "float-start me-3 flex h-6 items-center gap-2 [&_div:has(>label:empty)]:hidden";

/*
 * A field that takes a card's whole width when its fields go two to a line:
 * the row's name (its first field), a column of prose, and the row's
 * buttons.
 */
export const TABLE_CARD_WIDE_FIELD_CLASS_NAME: string =
  "[@container(min-width:30rem)]:col-span-2";

/*
 * The box the table is drawn in reaches the card's edges, as a card's ruled
 * body does (Card/CardSurface's CARD_RULED_BODY_CLASS_NAME): through the
 * card's padding, 20px on a phone and 24px from md up. Its rows' ends pad
 * their text back to where the card's own text starts. relative: the box
 * is the containing block of what is positioned absolutely inside it - a
 * screen reader's words (sr-only) in a cell scrolled out of sight - so its
 * scroll clips them; without it they widened the whole page.
 */
export const TABLE_SCROLL_BOX_CLASS_NAME: string = "relative -mx-5 md:-mx-6";

/*
 * The footer under the rows reaches the card's edges and its bottom the
 * same way, its pagination bar padded to the card's text
 * (Pagination's DefaultPaginationSize).
 */
export const TABLE_FOOTER_BLEED_CLASS_NAME: string = "-mx-5 -mb-6 md:-mx-6";

/*
 * The footer's band: the pagination bar's light grey, flush on the card's
 * bottom edge, clipped to the card's rounded corners - so its square
 * corners do not paint over the card's - unless the table is a section of
 * a card (CardSections), whose corners are square and whose divider runs
 * straight under it.
 */
export const TABLE_FOOTER_BAND_CLASS_NAME: string = `bg-gray-50 text-right ${TABLE_FOOTER_BLEED_CLASS_NAME} overflow-hidden`;

export const TABLE_FOOTER_ROUNDED_CLASS_NAME: string = "rounded-b-xl";

/*
 * Where the footer goes and what it looks like:
 *
 *   - with pagination, the band above, on the card's bottom edge;
 *   - with nothing to page through under an empty state or a load error,
 *     an empty band that still takes the card's bottom padding: the
 *     state's own padding (TableEmptyState's py-12) ends the card, as far
 *     below its words as above them;
 *   - with nothing to page through under rows - a table that shows every
 *     row on one page (disablePagination) - nothing at all: the footer
 *     stays out of the card's padding, and the card keeps it under the
 *     last row. Pulled into the padding, the empty footer left the last
 *     row's square white corners on the card's bottom edge, over its
 *     rounded corners and its bottom border (the Rule Library, #5246).
 */
export const getTableFooterClassName: (data: {
  hasPagination: boolean;
  // Rows (or the placeholders standing in for them) are the table's last line.
  endsWithRows: boolean;
  isCardSection: boolean;
}) => string = (data: {
  hasPagination: boolean;
  endsWithRows: boolean;
  isCardSection: boolean;
}): string => {
  if (!data.hasPagination && data.endsWithRows) {
    return "";
  }

  return data.isCardSection
    ? TABLE_FOOTER_BAND_CLASS_NAME
    : `${TABLE_FOOTER_BAND_CLASS_NAME} ${TABLE_FOOTER_ROUNDED_CLASS_NAME}`;
};

/*
 * A field of a card: its name over its value. A field whose value is only
 * the quiet dash is left out - TableRow leaves out the empty values it can
 * tell before they are drawn, and this the ones a page's own element draws
 * (a record's labels, its owners), which say they are empty only once
 * drawn.
 */
export const TABLE_MOBILE_FIELD_CLASS_NAME: string =
  "flex flex-col [&:has(>dd>[data-testid=table-empty-value]:only-child)]:hidden";

export const TABLE_MOBILE_FIELD_NAME_CLASS_NAME: string =
  "text-xs font-medium text-gray-500";

export const TABLE_MOBILE_FIELD_VALUE_CLASS_NAME: string =
  "min-w-0 break-words text-sm leading-6 text-gray-900";
