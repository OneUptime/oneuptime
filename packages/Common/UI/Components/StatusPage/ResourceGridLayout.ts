/*
 * STATUS PAGE > RESOURCES' GRID: A MATRIX WHERE IT FITS, A STACK WHERE IT
 * WOULD SCROLL SIDEWAYS (#7087).
 *
 * A grid group is edited as the matrix it renders as on the public status
 * page (ResourceGrid): one column per column axis value, at least 13rem
 * wide, and the row's value at the start of each row. When the grid's box
 * is narrower than that, the matrix scrolled sideways: a three-column grid
 * was 694px wide in the 316px a phone's Resources card leaves it (378px of
 * scroll), and some 720px in the 584px the card leaves it beside a 1280px
 * window's side menu (110px of scroll).
 *
 * Wherever the matrix would not fit its box (a container query on the
 * grid's box, which is what is narrow, whatever the window) the same table
 * is drawn as a stack: each row a box of its own, headed by its value, and
 * each of its cells a tile under the name of its column. Nothing scrolls
 * sideways. The table's own column headings are not drawn there: each
 * cell names its column instead (cellLabel), and is read with it.
 *
 * As many tiles share a line as the row's box has room for, at least 17rem
 * each (#7430): one to a line on a phone, two beside the side menu of a
 * 1280px or a 1440px window. Each cell used to be a line as wide as the
 * box, one under the other, with a chip or two at its start and the rest
 * empty, so a row of a three-column grid was three tall lines on a laptop,
 * and a grid of many columns was hard to scan while editing it. The tiles
 * are ruled off from each other and from the row's value as the cells were,
 * inside the row's own rounded box, as the public grid's tiles are
 * (PublicResourceGridLayout): a tile draws the rule above it and the one at
 * its start, which starts one pixel before its place, over the tile before
 * it. The first tile of a line has no tile before it: its start rule falls
 * on the row's own border, and the row's box, which clips what it holds to
 * its rounded corners, never draws it twice.
 *
 * Where the matrix fits, nothing changes: every class below that is not
 * under the container query is the class the grid had. So the query's width
 * is what this grid's matrix needs - the row's value and 13rem a column -
 * and a grid of more columns is a stack up to a wider box: a one-column grid
 * is a matrix on a phone, a three-column grid a stack beside a 1280px
 * window's side menu and a matrix from 1440px.
 */

// A column of the matrix: its heading is min-w-[13rem] (ResourceGrid).
export const RESOURCE_GRID_COLUMN_WIDTH_IN_REM: number = 13;

/*
 * Room for the rows' values at the start of each row: the row axis's name
 * ("REGION") over values that wrap a word to a line ("EU / West"). Some 5rem
 * in English; a little more is kept, so a grid at the edge of the query is
 * a stack rather than a matrix that scrolls a few pixels.
 */
export const RESOURCE_GRID_ROW_HEADING_WIDTH_IN_REM: number = 6;

/*
 * A tile of the stack, at least: the cell's chips, each a name beside its
 * Edit and ⋯ and, for someone who may remove it, its checkbox. 17rem keeps
 * a chip's name at least 140px with all of them drawn (a phone's, where
 * there is no hover to wait for), and lets two tiles share a line beside
 * the side menu of a 1280px window, whose Resources card leaves the grid
 * some 584px. A box narrower than one tile (a phone's 316px) has one tile
 * to a line, as wide as the box.
 */
export const RESOURCE_GRID_TILE_WIDTH_IN_REM: number = 17;

// The stack's lines of tiles: as many as fit, each as wide as the others.
export const RESOURCE_GRID_TILES_CLASS_NAME: string = `grid-cols-[repeat(auto-fill,minmax(min(100%,${RESOURCE_GRID_TILE_WIDTH_IN_REM}rem),1fr))]`;

/*
 * What a grid's matrix needs: room for its rows' values, and room for each
 * column. The editor's are the two above. The public status page's grid
 * (PublicResourceGridLayout) draws a status and an uptime in a cell rather
 * than chips with names, so it names narrower columns of its own.
 */
export interface ResourceGridSizes {
  rowHeadingWidthInRem: number;
  columnWidthInRem: number;
}

export const RESOURCE_GRID_SIZES: ResourceGridSizes = {
  rowHeadingWidthInRem: RESOURCE_GRID_ROW_HEADING_WIDTH_IN_REM,
  columnWidthInRem: RESOURCE_GRID_COLUMN_WIDTH_IN_REM,
};

type ColumnCountFunction<T> = (
  columnCount: number,
  sizes?: ResourceGridSizes,
) => T;

/*
 * What a grid of this many columns needs to be drawn as a matrix: the
 * editor's widths, unless a grid names its own.
 */
export const getResourceGridMatrixWidthInRem: ColumnCountFunction<number> = (
  columnCount: number,
  sizes: ResourceGridSizes = RESOURCE_GRID_SIZES,
): number => {
  return (
    sizes.rowHeadingWidthInRem +
    sizes.columnWidthInRem * Math.max(1, Math.floor(columnCount))
  );
};

/*
 * The widest box a grid's queries are written for (#12407): 240rem, 3,840px
 * - wider than any screen's Resources card or status page. The stylesheet
 * the page links is built with every query a grid can name (declared
 * below), so the queries count a grid's columns up to as many as fit in
 * it: 18 of the editor's, 26 of the public page's. A grid of more is a
 * stack in any box up to that, as it always was, and a matrix beyond it,
 * as one that fits there. Tailwind's runtime, which the page loaded
 * before, wrote the query of whatever count a grid had.
 */
export const RESOURCE_GRID_WIDEST_QUERY_IN_REM: number = 240;

// The most columns a grid's queries count: as many as fit in the widest.
export const getResourceGridMostQueriedColumns: (
  sizes?: ResourceGridSizes,
) => number = (sizes: ResourceGridSizes = RESOURCE_GRID_SIZES): number => {
  return Math.max(
    1,
    Math.floor(
      (RESOURCE_GRID_WIDEST_QUERY_IN_REM - sizes.rowHeadingWidthInRem) /
        sizes.columnWidthInRem,
    ),
  );
};

/*
 * The width a grid's queries name: what its matrix needs, of no more
 * columns than they count.
 */
export const getResourceGridQueryWidthInRem: ColumnCountFunction<number> = (
  columnCount: number,
  sizes: ResourceGridSizes = RESOURCE_GRID_SIZES,
): number => {
  return getResourceGridMatrixWidthInRem(
    Math.min(columnCount, getResourceGridMostQueriedColumns(sizes)),
    sizes,
  );
};

/*
 * The stack: the grid's box is no wider than its matrix needs.
 *
 * Its classes, and the matrix's below, are put together from the count of
 * columns, so the stylesheet is built with each the editor's grid can name
 * (Common/UI/esbuild-tailwind.js; Common/Tests/UI/
 * TailwindRuntimeClassesGuard.test.ts holds them to it):
 *
 * tailwind-runtime-classes: [@container(max-width:{19..240..13}rem)]:{block,hidden,flex,flex-col,gap-3,grid,grid-cols-[repeat(auto-fill,minmax(min(100%,17rem),1fr))],overflow-hidden,rounded-lg,border}
 * tailwind-runtime-classes: [@container(max-width:{19..240..13}rem)]:{static,col-span-full,rounded-t-lg,border-b-0,border-r-0,py-2,-ms-px,border-t,border-s}
 * tailwind-runtime-classes: [@container_not_(max-width:{19..240..13}rem)]:hidden
 */
export const getResourceGridStackVariant: ColumnCountFunction<string> = (
  columnCount: number,
  sizes: ResourceGridSizes = RESOURCE_GRID_SIZES,
): string => {
  return `[@container(max-width:${getResourceGridQueryWidthInRem(columnCount, sizes)}rem)]:`;
};

/*
 * The same query, negated: the matrix. What only the stack draws is drawn
 * by default and hidden here, never written with a bare `hidden` a query
 * shows again - a foreign .hidden{display:none !important} (Bootstrap,
 * a browser extension) would keep that hidden at every width
 * (ForeignHiddenRuleGuard).
 */
export const getResourceGridMatrixVariant: ColumnCountFunction<string> = (
  columnCount: number,
  sizes: ResourceGridSizes = RESOURCE_GRID_SIZES,
): string => {
  return `[@container_not_(max-width:${getResourceGridQueryWidthInRem(columnCount, sizes)}rem)]:`;
};

/*
 * Each part of the table: the classes it has in both layouts (the matrix's
 * own), what the stack adds, and what only the matrix adds. No colour is
 * ever under either query: dark mode remaps a colour's own class
 * (Theme.css), never one a variant names.
 */
export interface ResourceGridPart {
  base: string;
  stack: Array<string>;
  matrix: Array<string>;
}

export interface ResourceGridParts {
  table: ResourceGridPart;
  head: ResourceGridPart;
  body: ResourceGridPart;
  row: ResourceGridPart;
  rowHeading: ResourceGridPart;
  cell: ResourceGridPart;
  cellLabel: ResourceGridPart;
}

export const RESOURCE_GRID_PARTS: ResourceGridParts = {
  table: {
    base: "min-w-full border-separate border-spacing-0",
    stack: ["block"],
    matrix: [],
  },
  // Each cell names its column in the stack instead.
  head: { base: "", stack: ["hidden"], matrix: [] },
  body: { base: "", stack: ["flex", "flex-col", "gap-3"], matrix: [] },
  /*
   * A row of the stack: a box of its own, its value over a grid of its
   * cells' tiles, as many to a line as fit (#7430). It clips what it holds
   * to its rounded corners, so the start rule of a line's first tile, which
   * falls on the box's own border, is never drawn. Its border's colour is a
   * class of its own, outside the query (dark mode), which draws nothing in
   * the matrix, where a row has no border.
   */
  row: {
    base: "border-gray-200",
    stack: [
      "grid",
      RESOURCE_GRID_TILES_CLASS_NAME,
      "overflow-hidden",
      "rounded-lg",
      "border",
    ],
    matrix: [],
  },
  /*
   * The row's value: held at the start of a matrix that scrolls sideways,
   * and the heading of its box in the stack, across every column of tiles.
   * The tiles under it draw the rule between them.
   */
  rowHeading: {
    base: "sticky left-0 z-10 border-b border-r border-gray-200 bg-white px-3 py-3 text-left align-top text-xs font-semibold text-gray-800",
    stack: [
      "static",
      "col-span-full",
      "rounded-t-lg",
      "border-b-0",
      "border-r-0",
      "py-2",
    ],
    matrix: [],
  },
  /*
   * A cell: in the stack, a tile of its row's box, ruled off above (from
   * the row's value, or from the line of tiles before) and at its start
   * (from the tile before it), its start rule a pixel before its place, on
   * the tile before's last pixel, or on the row's border for a line's first.
   */
  cell: {
    base: "border-b border-gray-200 px-2 py-2 align-top",
    stack: ["block", "-ms-px", "border-b-0", "border-t", "border-s"],
    matrix: [],
  },
  /*
   * The cell's column, drawn as the column's heading is, over the cell's
   * chips in the stack; not drawn (nor read) in the matrix, whose column
   * heading names it.
   */
  cellLabel: {
    base: "px-1 pb-1.5 text-[11px] font-semibold uppercase tracking-wide text-gray-500",
    stack: [],
    matrix: ["hidden"],
  },
};

export interface ResourceGridClassNames {
  // The grid's box: what the query measures.
  grid: string;
  table: string;
  head: string;
  body: string;
  row: string;
  rowHeading: string;
  cell: string;
  cellLabel: string;
}

// The grid's box: what the query measures.
export const RESOURCE_GRID_CLASS_NAME: string = "[container-type:inline-size]";

type PartClassNameFunction = (data: {
  part: ResourceGridPart;
  stackVariant: string;
  matrixVariant: string;
}) => string;

/*
 * A part's classes: its own, then what the stack adds under the stack's
 * query, then what only the matrix adds under the negated one.
 */
export const getResourceGridPartClassName: PartClassNameFunction = (data: {
  part: ResourceGridPart;
  stackVariant: string;
  matrixVariant: string;
}): string => {
  return [
    data.part.base,
    ...data.part.stack.map((token: string): string => {
      return `${data.stackVariant}${token}`;
    }),
    ...data.part.matrix.map((token: string): string => {
      return `${data.matrixVariant}${token}`;
    }),
  ]
    .filter(Boolean)
    .join(" ");
};

// Every part's classes, for a grid of this many columns.
export const getResourceGridClassNames: ColumnCountFunction<
  ResourceGridClassNames
> = (columnCount: number): ResourceGridClassNames => {
  const stackVariant: string = getResourceGridStackVariant(columnCount);
  const matrixVariant: string = getResourceGridMatrixVariant(columnCount);
  const classNameOf: (part: ResourceGridPart) => string = (
    part: ResourceGridPart,
  ): string => {
    return getResourceGridPartClassName({
      part: part,
      stackVariant: stackVariant,
      matrixVariant: matrixVariant,
    });
  };

  return {
    grid: RESOURCE_GRID_CLASS_NAME,
    table: classNameOf(RESOURCE_GRID_PARTS.table),
    head: classNameOf(RESOURCE_GRID_PARTS.head),
    body: classNameOf(RESOURCE_GRID_PARTS.body),
    row: classNameOf(RESOURCE_GRID_PARTS.row),
    rowHeading: classNameOf(RESOURCE_GRID_PARTS.rowHeading),
    cell: classNameOf(RESOURCE_GRID_PARTS.cell),
    cellLabel: classNameOf(RESOURCE_GRID_PARTS.cellLabel),
  };
};

/*
 * A chip: where a pointer can hover, its actions below wait at its end, out
 * of its row, until they are shown, so it is the box they are placed in. It
 * keeps the height its buttons give it (3.125rem: their 36px, its padding
 * and its border) while they are out of its
 * row, so showing them moves nothing up or down.
 */
export const RESOURCE_GRID_CHIP_CLASS_NAME: string =
  "group relative flex min-h-[3.125rem] items-center justify-between gap-2 rounded-lg border px-2 py-1.5 text-xs shadow-sm transition-shadow hover:shadow";

/*
 * A chip's Edit and ⋯ fade in on hover and on keyboard focus, so a cell
 * full of monitors reads as names rather than as a column of icons.
 * Neither of those holds while the ⋯ menu is open, though: the menu is
 * drawn in the body, so the pointer leaves the chip to reach it and focus
 * moves into it - and the trigger the menu hangs from would fade out from
 * under it. The trigger says it is expanded for as long as the menu is
 * open, so that is what keeps it shown.
 *
 * Where a pointer can hover (hover: hover) they take no room while they
 * are not shown (absolute, at the chip's end, where nothing can reach them
 * without hovering the chip): a name in a 13rem column had 56px -
 * "Check..." - beside 74px of nothing, and now has the chip's width (#7087).
 * Shown - hovered, focused, or its menu open - they take their room again
 * (static), and the name gives way to them, ending in "..." at its own end
 * whichever way it reads. Laid over the name instead, they would hide an
 * English name's start on an Arabic page, where a chip ends on the left.
 * They come and go at once, as the name gives way at once: a fade would
 * draw them over the name for its length as they leave.
 *
 * A phone or a tablet has no hover (hover: none): there the buttons are
 * always drawn, in their own room, as a list's row draws them (#7087).
 * Before, they were not seen until one was focused, though their room was
 * kept.
 */
export const RESOURCE_GRID_CHIP_ACTIONS_CLASS_NAME: string =
  "flex flex-shrink-0 items-center gap-0.5 opacity-0 focus-within:opacity-100 group-hover:opacity-100 has-[[aria-expanded=true]]:opacity-100 [@media(hover:none)]:opacity-100 [@media(hover:hover)]:absolute [@media(hover:hover)]:inset-y-0 [@media(hover:hover)]:right-2 focus-within:static group-hover:static has-[[aria-expanded=true]]:static";
