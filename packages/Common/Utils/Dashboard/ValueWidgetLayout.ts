/*
 * Everything the dashboard Value widget needs in order to decide how big to
 * draw itself, derived by arithmetic from the tile size the canvas reports.
 *
 * It lives here rather than in the renderer for the same reason
 * ClockWidgetFormat.ts does: none of it needs a DOM, so it is unit-testable,
 * and the renderer stays a straight translation of these numbers into inline
 * styles. Measuring the rendered text instead would cost a second render on
 * every resize frame — the exact re-measure flicker DashboardBaseComponent's
 * constant edit-mode padding exists to avoid.
 *
 * The contract with the renderer is that EVERY optional row is drawn at the
 * pixel height returned here, with `shrink-0`, so the stack sums to the
 * content box by construction. Before this existed the value row was the only
 * shrinkable flex item (Tailwind's `truncate` sets overflow:hidden, which
 * zeroes a flex item's automatic minimum size), so the whole vertical deficit
 * landed on the big number and its glyphs were sliced in half — or, in edit
 * mode at the default 3x1 tile, clipped away entirely.
 */

/**
 * What the widget chrome puts between the tile edge and the widget's own
 * content box. DashboardBaseComponent draws every widget in a card with a 1px
 * `border` and wraps the child in `padding: 12px`, 28px of it at the top in
 * edit mode for the drag handle it overlays.
 *
 * The canvas hands each widget its OUTER tile size, so a sizer that skips this
 * overstates the box by 26px (42px while editing). On the shipped 3x1 default
 * that is around a third of the usable height, which is most of the reason the
 * big number ended up sliced.
 *
 * ClockWidgetFormat.ts uses 24/24/40 for the same three sums — it is
 * missing the card's 1px border. That is a separate (much smaller) bug; the
 * clock keeps 4px of its own vertical breathing room which absorbs it, and
 * correcting it there would churn 300 lines of unrelated tests.
 */
const TILE_BORDER_IN_PX: number = 1;
const TILE_PADDING_IN_PX: number = 12;
const TILE_TOP_PADDING_EDIT_MODE_IN_PX: number = 28;

/**
 * A tile that shows one number is the only widget that can be a single column
 * wide, and beside the side menu a column is 38px wide in a 1024px window and
 * 60 in a 1280px one. The padding at its two sides took 24 of them, and "54.9"
 * was cut to "5…" (issue #22194). So the sides of such a tile get less with
 * its width: the whole padding from 120px up, and 2px on one of 40px or less.
 */
const LEAST_SIDE_PADDING_IN_PX: number = 2;
const LEAST_SIDE_PADDING_TILE_WIDTH_IN_PX: number = 40;
const WHOLE_SIDE_PADDING_TILE_WIDTH_IN_PX: number = 120;

/** Breathing room kept inside the content box so text never sits flush. */
const VALUE_HORIZONTAL_PADDING_IN_PX: number = 8;

/**
 * line-height on the value row. Inter's content area is 1.21em (typo ascender
 * 0.96875 + descender 0.24121), so the previous 1.15 let glyphs paint outside
 * their own line box and the row's clip shaved them. 1.25 keeps the ink inside
 * the box the budget reserved for it.
 */
export const VALUE_LINE_HEIGHT_RATIO: number = 1.25;

/** The unit suffix is drawn at this fraction of the value font size. */
export const VALUE_UNIT_FONT_SCALE: number = 0.36;

/**
 * Advance width of one character, as a fraction of the font size. The value
 * row is `tabular-nums`, so every digit has the same advance; `.` `,` `-` are
 * narrower than 0.62em and the row also carries `letter-spacing: -0.03em`, so
 * this over-estimates. That is the safe direction: the failure mode is a
 * slightly smaller number rather than a clipped one.
 */
const VALUE_CHAR_WIDTH_RATIO: number = 0.62;
const UNIT_CHAR_WIDTH_RATIO: number = 0.58;

/**
 * What the characters of a number take one by one, each a little more than
 * Inter's bold does at that letter-spacing. Read where the estimate above
 * would draw a number smaller than it can be, on a tile one column wide: a
 * point takes less than half of a digit's room, which is what "99.95" fits by.
 * What is not listed (a scale in words, "Mio." or "万") takes what it does in
 * a word.
 */
const NUMBER_CHARACTER_WIDTH_RATIOS: ReadonlyArray<{
  characters: string;
  widthRatio: number;
}> = [
  { characters: "0123456789+-−", widthRatio: 0.62 },
  { characters: "۰۱۲۳۴۵۶۷۸۹", widthRatio: 0.68 },
  { characters: ".,’ \u00A0\u202F", widthRatio: 0.25 },
  { characters: "٫٬", widthRatio: 0.45 },
  { characters: "KBTP", widthRatio: 0.69 },
  { characters: "M", widthRatio: 0.9 },
];

/**
 * The same for words in the number's place (issue #16498): a value mapping's
 * "DOWN", the status of a monitor the widget follows. Letters are far from
 * one width: a bold capital takes three quarters of the font size, an M or a
 * W all of it, an i or a space less than half, and a Chinese, Japanese or
 * Korean character, or an emoji, a full square. Each is a little more than
 * Inter's bold takes, so words, too, come out slightly small rather than cut
 * short.
 */
const NARROW_CHARACTER_WIDTH_RATIO: number = 0.4;
const LETTER_WIDTH_RATIO: number = 0.64;
const CAPITAL_LETTER_WIDTH_RATIO: number = 0.78;
const WIDE_CHARACTER_WIDTH_RATIO: number = 1.05;

const NARROW_CHARACTERS: string = " \u00A0iIjlftr.,:;!|'’\"()[]-";
const WIDE_CHARACTERS: string = "mwMW@%—…";
const CAPITAL_LETTER: RegExp = /^\p{Lu}$/u;
const FULL_WIDTH_CHARACTER: RegExp =
  /^[\u1100-\u11FF\u2E80-\uA4CF\uAC00-\uD7AF\uF900-\uFAFF\uFE30-\uFE4F\uFF00-\uFF60\u{1F000}-\u{3FFFF}]$/u;

/** Title row: font clamped to this range, at line-height 1.5 plus `mb-0.5`. */
const TITLE_FONT_HEIGHT_FRACTION: number = 0.11;
const MIN_TITLE_FONT_SIZE_IN_PX: number = 11;
const MAX_TITLE_FONT_SIZE_IN_PX: number = 14;
const TITLE_LINE_HEIGHT_RATIO: number = 1.5;
const TITLE_ROW_MARGIN_IN_PX: number = 2;

/** Status row: the trend arrow, or the hovered point's timestamp. */
const MIN_STATUS_FONT_SIZE_IN_PX: number = 10;
const MAX_STATUS_FONT_SIZE_IN_PX: number = 12;
const STATUS_LINE_HEIGHT_RATIO: number = 1.5;
const STATUS_ROW_MARGIN_IN_PX: number = 2;

/** Sparkline row: the chart plus the `mt-1` above it. */
const SPARKLINE_HEIGHT_FRACTION: number = 0.18;
const MIN_SPARKLINE_HEIGHT_IN_PX: number = 16;
const MAX_SPARKLINE_HEIGHT_IN_PX: number = 28;
const SPARKLINE_ROW_MARGIN_IN_PX: number = 4;
const SPARKLINE_WIDTH_FRACTION: number = 0.6;
const MIN_SPARKLINE_WIDTH_IN_PX: number = 32;
const MAX_SPARKLINE_WIDTH_IN_PX: number = 120;

export const MIN_VALUE_FONT_SIZE_IN_PX: number = 14;
export const MAX_VALUE_FONT_SIZE_IN_PX: number = 96;

/**
 * A number is written whole for as long as that leaves it this size, and with
 * fewer figures on a tile too narrow for it (hasRoomForNumber).
 */
const MIN_WHOLE_NUMBER_FONT_SIZE_IN_PX: number = 11;

/**
 * Where 14px would cut it short, the value line is drawn a little smaller: a
 * tile one column wide says "DOWN" at 10px, and "99.95" at 12. The number
 * that stays beside words, in the unit's place, never gets smaller than 11px,
 * as a unit may: the words get smaller first, and under
 * MIN_VALUE_FONT_SIZE_IN_PX they stand alone.
 */
export const MIN_NARROW_VALUE_FONT_SIZE_IN_PX: number = 10;
export const MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX: number = 11;

/**
 * Value-row heights we refuse to drop below in order to show an optional row.
 * A Value widget exists to show one number; a title that shrinks the digits to
 * the legibility floor has taken more than it is worth.
 *
 * Crossing either of these steps the font size — a row that appears has to
 * take its height from somewhere. That step is deliberate and bounded (the
 * number never goes below MIN_VALUE_FONT_SIZE_IN_PX and is never clipped);
 * making it continuous would mean never showing a title on a short tile.
 *
 * The title's gate lets a one-row tile on the board's shortest row keep its
 * name: rows are 70px on every board 500 to 950px wide and on a phone, where
 * the widgets are one under another (DASHBOARD_MIN_ROW_HEIGHT_IN_PX in
 * DashboardBoardLayout). Such a tile has a 44px content box; its 18.5px
 * title leaves 25.5px for a 20px number. At 26px the title fell half a pixel
 * short, so the shipped 3x1 tile showed a number with no name on a laptop
 * beside the side menu and on every phone.
 */
const TITLE_GATE_VALUE_ROW_IN_PX: number = 25;
const STATUS_GATE_VALUE_ROW_IN_PX: number = 40;

/**
 * Below this content width the title and the trend cannot share a line without
 * both truncating to nothing, so the compact header is not offered.
 */
const COMPACT_HEADER_MIN_CONTENT_WIDTH_IN_PX: number = 180;

/**
 * What the trend needs, "↓ 32.6%" or German's "↓ 32,6 %", in multiples of its
 * font size: one of a laptop's columns has less, and cut its last figure off.
 */
const STATUS_WIDTH_IN_FONT_UNITS: number = 5.2;

/** The value row height at which the value font reaches its ceiling. */
const MAX_VALUE_ROW_HEIGHT_IN_PX: number =
  MAX_VALUE_FONT_SIZE_IN_PX * VALUE_LINE_HEIGHT_RATIO;

export enum ValueWidgetStackMode {
  /** Title, value, status and sparkline each on their own row. */
  Column = "Column",
  /** Title and status share one line above the value. */
  Compact = "Compact",
}

export interface ValueContentBox {
  widthInPx: number;
  heightInPx: number;
}

export interface ValueWidgetLayout {
  stackMode: ValueWidgetStackMode;
  contentWidthInPx: number;
  contentHeightInPx: number;
  showTitle: boolean;
  showStatusRow: boolean;
  showSparkline: boolean;
  showUnit: boolean;
  titleFontSizeInPx: number;
  statusFontSizeInPx: number;
  valueFontSizeInPx: number;
  unitFontSizeInPx: number;
  headerRowHeightInPx: number;
  titleRowHeightInPx: number;
  statusRowHeightInPx: number;
  sparklineRowHeightInPx: number;
  valueRowHeightInPx: number;
  sparklineWidthInPx: number;
  sparklineHeightInPx: number;
}

type ClampFunction = (value: number, min: number, max: number) => number;

const clamp: ClampFunction = (
  value: number,
  min: number,
  max: number,
): number => {
  return Math.max(Math.min(value, max), min);
};

/**
 * The padding at each side of a tile that shows one number, for the width it
 * has. The card around it (DashboardBaseComponent) and the sizer below both
 * ask here, so the number is sized to the box it is drawn in.
 */
export type GetValueTileSidePaddingFunction = (widthInPx: number) => number;

export const getValueTileSidePaddingInPx: GetValueTileSidePaddingFunction = (
  widthInPx: number,
): number => {
  const share: number = clamp(
    (widthInPx - LEAST_SIDE_PADDING_TILE_WIDTH_IN_PX) /
      (WHOLE_SIDE_PADDING_TILE_WIDTH_IN_PX -
        LEAST_SIDE_PADDING_TILE_WIDTH_IN_PX),
    0,
    1,
  );

  return (
    LEAST_SIDE_PADDING_IN_PX +
    (TILE_PADDING_IN_PX - LEAST_SIDE_PADDING_IN_PX) * share
  );
};

/**
 * Turn the OUTER tile size the dashboard canvas reports into the box the
 * widget actually gets to draw in, by subtracting the chrome around it.
 *
 * Edit mode is not cosmetic: the drag handle takes another 16px off the top,
 * so a widget that only just fits while viewing loses its bottom row — or its
 * entire number — the moment the dashboard is edited.
 */
export type GetValueContentBoxFunction = (data: {
  widthInPx: number;
  heightInPx: number;
  isEditMode?: boolean | undefined;
}) => ValueContentBox;

export const getValueContentBox: GetValueContentBoxFunction = (data: {
  widthInPx: number;
  heightInPx: number;
  isEditMode?: boolean | undefined;
}): ValueContentBox => {
  const horizontalChrome: number =
    2 * (TILE_BORDER_IN_PX + getValueTileSidePaddingInPx(data.widthInPx));
  const verticalChrome: number =
    2 * TILE_BORDER_IN_PX +
    (data.isEditMode ? TILE_TOP_PADDING_EDIT_MODE_IN_PX : TILE_PADDING_IN_PX) +
    TILE_PADDING_IN_PX;

  return {
    widthInPx: Math.max(data.widthInPx - horizontalChrome, 0),
    heightInPx: Math.max(data.heightInPx - verticalChrome, 0),
  };
};

/** The unit after the value, in multiples of the unit's own font size. */
type GetUnitWidthInUnitFontUnitsFunction = (unitText: string) => number;

const getUnitWidthInUnitFontUnits: GetUnitWidthInUnitFontUnitsFunction = (
  unitText: string,
): number => {
  // The unit is preceded by a space, drawn at the unit size.
  return unitText.length > 0
    ? (unitText.length + 1) * UNIT_CHAR_WIDTH_RATIO
    : 0;
};

/** How wide words read in bold, in multiples of their font size. */
type GetWordsWidthInFontUnitsFunction = (words: string) => number;

export const getWordsWidthInFontUnits: GetWordsWidthInFontUnitsFunction = (
  words: string,
): number => {
  let width: number = 0;

  for (const character of words) {
    if (NARROW_CHARACTERS.includes(character)) {
      width += NARROW_CHARACTER_WIDTH_RATIO;
    } else if (
      WIDE_CHARACTERS.includes(character) ||
      FULL_WIDTH_CHARACTER.test(character)
    ) {
      width += WIDE_CHARACTER_WIDTH_RATIO;
    } else if (CAPITAL_LETTER.test(character)) {
      width += CAPITAL_LETTER_WIDTH_RATIO;
    } else {
      width += LETTER_WIDTH_RATIO;
    }
  }

  return width;
};

/** How wide a number reads, character by character, in multiples of its font size. */
type GetNumberWidthInFontUnitsFunction = (valueText: string) => number;

const getNumberWidthInFontUnits: GetNumberWidthInFontUnitsFunction = (
  valueText: string,
): number => {
  let width: number = 0;

  for (const character of valueText) {
    width +=
      NUMBER_CHARACTER_WIDTH_RATIOS.find(
        (entry: { characters: string; widthRatio: number }): boolean => {
          return entry.characters.includes(character);
        },
      )?.widthRatio ?? getWordsWidthInFontUnits(character);
  }

  return width;
};

/**
 * Whether a tile this wide has room for a number as it is written. The
 * renderer writes one it has not with fewer figures: "12.35K" cut to "12.3…"
 * reads as twelve, and "12.3K" is what it is.
 */
export type HasRoomForNumberFunction = (data: {
  widthInPx: number;
  valueText: string;
}) => boolean;

export const hasRoomForNumber: HasRoomForNumberFunction = (data: {
  widthInPx: number;
  valueText: string;
}): boolean => {
  return (
    getNumberWidthInFontUnits(data.valueText) *
      MIN_WHOLE_NUMBER_FONT_SIZE_IN_PX <=
    getValueContentBox({ widthInPx: data.widthInPx, heightInPx: 0 }).widthInPx
  );
};

/**
 * The smallest a number is drawn: 14px, or on a tile too narrow for that what
 * its characters have room for, down to 10px.
 */
type GetSmallestNumberFontSizeFunction = (data: {
  contentWidthInPx: number;
  valueText: string;
}) => number;

const getSmallestNumberFontSizeInPx: GetSmallestNumberFontSizeFunction =
  (data: { contentWidthInPx: number; valueText: string }): number => {
    const widthInFontUnits: number = getNumberWidthInFontUnits(data.valueText);

    return widthInFontUnits <= 0
      ? MIN_VALUE_FONT_SIZE_IN_PX
      : clamp(
          data.contentWidthInPx / widthInFontUnits,
          MIN_NARROW_VALUE_FONT_SIZE_IN_PX,
          MIN_VALUE_FONT_SIZE_IN_PX,
        );
  };

/**
 * How wide the value line reads, in multiples of the value font size — the
 * digits at full size plus the unit symbol at its reduced size. Used to size
 * the number to the tile instead of letting "23.5 °C" spill off a narrow one.
 *
 * The old widget derived its font size from the tile HEIGHT alone, which is
 * why a narrow, tall widget could never be made to fit: growing it grew the
 * font just as fast as it grew the room.
 */
export type GetValueWidthInFontUnitsFunction = (data: {
  valueText: string;
  unitText: string;
  // The value is words: each character takes its own width.
  isWords?: boolean | undefined;
}) => number;

export const getValueWidthInFontUnits: GetValueWidthInFontUnitsFunction =
  (data: {
    valueText: string;
    unitText: string;
    isWords?: boolean | undefined;
  }): number => {
    return (
      (data.isWords
        ? getWordsWidthInFontUnits(data.valueText)
        : data.valueText.length * VALUE_CHAR_WIDTH_RATIO) +
      getUnitWidthInUnitFontUnits(data.unitText) * VALUE_UNIT_FONT_SCALE
    );
  };

type GetWidthLimitedFontSizeFunction = (data: {
  widthBudgetInPx: number;
  valueText: string;
  unitText: string;
  isWords: boolean;
}) => number;

const getWidthLimitedFontSizeInPx: GetWidthLimitedFontSizeFunction = (data: {
  widthBudgetInPx: number;
  valueText: string;
  unitText: string;
  isWords: boolean;
}): number => {
  const widthInFontUnits: number = getValueWidthInFontUnits(data);

  if (widthInFontUnits <= 0) {
    return MAX_VALUE_FONT_SIZE_IN_PX;
  }

  const fontSizeInPx: number = data.widthBudgetInPx / widthInFontUnits;

  if (
    !data.isWords ||
    data.unitText.length === 0 ||
    fontSizeInPx * VALUE_UNIT_FONT_SCALE >=
      MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX
  ) {
    return fontSizeInPx;
  }

  // The number beside the words stops shrinking: they have what it leaves.
  return (
    (data.widthBudgetInPx -
      getUnitWidthInUnitFontUnits(data.unitText) *
        MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX) /
    getWordsWidthInFontUnits(data.valueText)
  );
};

/**
 * Solve the whole layout in one forward pass: which optional rows the tile can
 * still afford, how tall each of them is, and how big the number can be on
 * BOTH axes once they have taken their share.
 */
export type GetValueWidgetLayoutFunction = (data: {
  widthInPx: number;
  heightInPx: number;
  isEditMode?: boolean | undefined;
  hasTitle: boolean;
  hasTrend: boolean;
  hasSparklineData: boolean;
  valueText: string;
  unitText: string;
  /**
   * `valueText` is words that stand in the number's place, and `unitText` the
   * number itself, where it stays beside them. The rows are the same as the
   * number's own: none depends on what the value line says.
   */
  isWords?: boolean | undefined;
}) => ValueWidgetLayout;

export const getValueWidgetLayout: GetValueWidgetLayoutFunction = (data: {
  widthInPx: number;
  heightInPx: number;
  isEditMode?: boolean | undefined;
  hasTitle: boolean;
  hasTrend: boolean;
  hasSparklineData: boolean;
  valueText: string;
  unitText: string;
  isWords?: boolean | undefined;
}): ValueWidgetLayout => {
  const isWords: boolean = data.isWords === true;
  const contentBox: ValueContentBox = getValueContentBox(data);
  const contentHeightInPx: number = contentBox.heightInPx;
  const contentWidthInPx: number = contentBox.widthInPx;

  const titleFontSizeInPx: number = clamp(
    contentHeightInPx * TITLE_FONT_HEIGHT_FRACTION,
    MIN_TITLE_FONT_SIZE_IN_PX,
    MAX_TITLE_FONT_SIZE_IN_PX,
  );
  const titleRowHeightInPx: number =
    titleFontSizeInPx * TITLE_LINE_HEIGHT_RATIO + TITLE_ROW_MARGIN_IN_PX;

  const statusFontSizeInPx: number = clamp(
    contentHeightInPx * TITLE_FONT_HEIGHT_FRACTION,
    MIN_STATUS_FONT_SIZE_IN_PX,
    MAX_STATUS_FONT_SIZE_IN_PX,
  );
  const statusRowHeightInPx: number =
    statusFontSizeInPx * STATUS_LINE_HEIGHT_RATIO + STATUS_ROW_MARGIN_IN_PX;

  const sparklineHeightInPx: number = clamp(
    contentHeightInPx * SPARKLINE_HEIGHT_FRACTION,
    MIN_SPARKLINE_HEIGHT_IN_PX,
    MAX_SPARKLINE_HEIGHT_IN_PX,
  );
  const sparklineRowHeightInPx: number =
    sparklineHeightInPx + SPARKLINE_ROW_MARGIN_IN_PX;

  /*
   * The trend arrow and the hovered point's timestamp share one slot, so a
   * tile that could show either has to reserve it up front. Neither term
   * depends on whether the cursor is on the chart — that is what makes the
   * hover swap provably unable to move anything. The old layout claimed this
   * and did not deliver it: the timestamp was unconstrained and wrapped.
   */
  const hasStatus: boolean =
    (data.hasTrend || data.hasSparklineData) &&
    contentWidthInPx >= statusFontSizeInPx * STATUS_WIDTH_IN_FONT_UNITS;

  /*
   * A short tile stacks title / value / trend and runs out of height; putting
   * the title and the trend on one line hands that height back to the number.
   * The switch sits exactly where the stacked layout stops being able to keep
   * the value at its ceiling, so crossing it cannot change the rendered font
   * size: below it the compact value row is still at least MAX_VALUE_ROW, and
   * above it the stacked value row is at least MAX_VALUE_ROW too.
   */
  const stackedValueRowInPx: number =
    contentHeightInPx -
    (data.hasTitle ? titleRowHeightInPx : 0) -
    (hasStatus ? statusRowHeightInPx : 0);

  const stackMode: ValueWidgetStackMode =
    data.hasTitle &&
    hasStatus &&
    contentWidthInPx >= COMPACT_HEADER_MIN_CONTENT_WIDTH_IN_PX &&
    stackedValueRowInPx < MAX_VALUE_ROW_HEIGHT_IN_PX
      ? ValueWidgetStackMode.Compact
      : ValueWidgetStackMode.Column;

  let showTitle: boolean = false;
  let showStatusRow: boolean = false;
  let showSparkline: boolean = false;

  if (stackMode === ValueWidgetStackMode.Compact) {
    const headerCandidateInPx: number = Math.max(
      titleRowHeightInPx,
      statusRowHeightInPx,
    );
    if (contentHeightInPx - headerCandidateInPx >= TITLE_GATE_VALUE_ROW_IN_PX) {
      showTitle = true;
      showStatusRow = true;
    }
  } else {
    /*
     * Hand the height out in priority order, never spending a pixel we do not
     * have and never letting an optional row take the number below a size
     * worth reading.
     */
    let spentInPx: number = 0;

    if (
      data.hasTitle &&
      contentHeightInPx - spentInPx - titleRowHeightInPx >=
        TITLE_GATE_VALUE_ROW_IN_PX
    ) {
      showTitle = true;
      spentInPx = spentInPx + titleRowHeightInPx;
    }

    if (
      hasStatus &&
      contentHeightInPx - spentInPx - statusRowHeightInPx >=
        STATUS_GATE_VALUE_ROW_IN_PX
    ) {
      showStatusRow = true;
      spentInPx = spentInPx + statusRowHeightInPx;
    }

    /*
     * The sparkline is admitted only once the value font is ALREADY at its
     * ceiling, so switching it on cannot make the number smaller. This
     * replaces a `dashboardComponentHeightInPx > 100` test, which compared the
     * OUTER tile height and then added a row to a box 26-42px smaller than the
     * number it had tested — a 40px change in browser width took the value box
     * from 34.9px to 9.2px, i.e. from a readable number to a dark sliver.
     */
    if (
      data.hasSparklineData &&
      contentHeightInPx - spentInPx - sparklineRowHeightInPx >=
        MAX_VALUE_ROW_HEIGHT_IN_PX
    ) {
      showSparkline = true;
    }
  }

  /*
   * Give the status slot back when neither occupant can appear: no trend, and
   * no sparkline left to hover. Recomputing the reservation from the final
   * flags (rather than decrementing as we go) keeps one source of truth, and
   * because this only ever SHRINKS the reservation it cannot invalidate the
   * sparkline decision, which was taken with the row still reserved. Moving
   * this above the sparkline gate would reintroduce that oscillation.
   */
  if (showStatusRow && !data.hasTrend && !showSparkline) {
    showStatusRow = false;
  }

  const headerRowHeightInPx: number =
    stackMode === ValueWidgetStackMode.Compact
      ? Math.max(
          showTitle ? titleRowHeightInPx : 0,
          showStatusRow ? statusRowHeightInPx : 0,
        )
      : 0;

  const reservedInPx: number =
    stackMode === ValueWidgetStackMode.Compact
      ? headerRowHeightInPx
      : (showTitle ? titleRowHeightInPx : 0) +
        (showStatusRow ? statusRowHeightInPx : 0) +
        (showSparkline ? sparklineRowHeightInPx : 0);

  const valueRowHeightInPx: number = Math.max(
    contentHeightInPx - reservedInPx,
    0,
  );

  const heightLimitedFontInPx: number =
    valueRowHeightInPx / VALUE_LINE_HEIGHT_RATIO;

  const widthBudgetInPx: number = Math.max(
    contentWidthInPx - VALUE_HORIZONTAL_PADDING_IN_PX,
    0,
  );

  /*
   * Try the number with its unit, and drop the unit only when carrying it
   * would force the digits below the legibility floor on WIDTH. Gating on
   * width alone matters: when height is the binding constraint, dropping the
   * unit recovers nothing, so there is no reason to lose the information. The
   * renderer keeps the full string on the element's `title` either way.
   */
  const fontWithUnitInPx: number = getWidthLimitedFontSizeInPx({
    widthBudgetInPx: widthBudgetInPx,
    valueText: data.valueText,
    unitText: data.unitText,
    isWords: isWords,
  });

  const showUnit: boolean =
    data.unitText.length > 0 && fontWithUnitInPx >= MIN_VALUE_FONT_SIZE_IN_PX;

  const widthLimitedFontInPx: number = showUnit
    ? fontWithUnitInPx
    : getWidthLimitedFontSizeInPx({
        widthBudgetInPx: widthBudgetInPx,
        valueText: data.valueText,
        unitText: "",
        isWords: isWords,
      });

  const valueFontSizeInPx: number = clamp(
    Math.min(heightLimitedFontInPx, widthLimitedFontInPx),
    isWords
      ? MIN_NARROW_VALUE_FONT_SIZE_IN_PX
      : getSmallestNumberFontSizeInPx({
          contentWidthInPx: contentWidthInPx,
          valueText: data.valueText,
        }),
    MAX_VALUE_FONT_SIZE_IN_PX,
  );

  return {
    stackMode: stackMode,
    contentWidthInPx: contentWidthInPx,
    contentHeightInPx: contentHeightInPx,
    showTitle: showTitle,
    showStatusRow: showStatusRow,
    showSparkline: showSparkline,
    showUnit: showUnit,
    titleFontSizeInPx: titleFontSizeInPx,
    statusFontSizeInPx: statusFontSizeInPx,
    valueFontSizeInPx: valueFontSizeInPx,
    unitFontSizeInPx: isWords
      ? Math.max(
          valueFontSizeInPx * VALUE_UNIT_FONT_SCALE,
          MIN_VALUE_BESIDE_WORDS_FONT_SIZE_IN_PX,
        )
      : valueFontSizeInPx * VALUE_UNIT_FONT_SCALE,
    headerRowHeightInPx: headerRowHeightInPx,
    titleRowHeightInPx: titleRowHeightInPx,
    statusRowHeightInPx: statusRowHeightInPx,
    sparklineRowHeightInPx: sparklineRowHeightInPx,
    valueRowHeightInPx: valueRowHeightInPx,
    sparklineWidthInPx: Math.min(
      Math.max(
        contentWidthInPx * SPARKLINE_WIDTH_FRACTION,
        MIN_SPARKLINE_WIDTH_IN_PX,
      ),
      contentWidthInPx,
      MAX_SPARKLINE_WIDTH_IN_PX,
    ),
    sparklineHeightInPx: sparklineHeightInPx,
  };
};
