import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import { EventDurationPart } from "../../Utils/EventDuration";

/*
 * How the header of an incident, an alert, an episode and a scheduled
 * maintenance event is laid out (EventStatusPanel.tsx), kept free of React
 * so the rules are pinned in a plain test.
 *
 * The header sits beside the record's side menu, so how wide it is depends
 * on the menu and the window together: about 330px of card on a phone, 420
 * at a 768px window, 620 at 1024, 880 at 1280 and 1040 at 1440. So the
 * header is a size container, and everything in it follows the header's own
 * width, never the window's:
 *
 *   - the top row says how severe it is and how long it has been going on.
 *     The record's name is the page's own title, and its state is the strip
 *     under this row, so neither is said again here - but on a header too
 *     narrow to draw the states side by side the strip is a list under the
 *     buttons, and the state is a pill in this row too (#22021);
 *   - the actions sit at the right of the top row, beside the pills,
 *     whenever the header is wide enough for both - how wide that is depends
 *     on the buttons there are and their words in the reader's language, so
 *     the header works it out from them (getEventHeaderActionsBesideWidth)
 *     and picks the container query that matches. Narrower, they take a row
 *     of their own under the pills, at the right, and on a phone they grow
 *     to fill it;
 *   - what moves the record to another state is a button, and everything else
 *     a reader can do here is quiet - gray words after an icon, with no
 *     border - and after the buttons, on a phone on a row of its own
 *     (EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME);
 *   - an event's other states open from a chevron joined to the main state
 *     button, one button in two parts that grows and wraps as any other
 *     (EVENT_HEADER_SPLIT_CLASS_NAME);
 *   - a ⋯ of other actions, where a header has one (an exception's,
 *     ExceptionSummary), is in its top-right corner at every width: at the
 *     end of the buttons beside the pills, and in the corner itself when the
 *     buttons are under them - never left alone on a row after them;
 *   - then the record's way through its states as one strip, each with when
 *     it came into it and who moved it there (EventStateTrack);
 *   - then what the reader needs at a glance - who is on it, what it is
 *     about - as labelled facts on a grid of two to five columns;
 *   - and last, a band of its own for what the page wants read next: the AI
 *     root cause analysis (or that OneUptime AI is on it), a maintenance
 *     event that missed its start, an episode that could not be refreshed.
 *
 * An exception's header (ExceptionSummary) has no page title above it that
 * says its message, so it draws a title of its own in the same rows.
 *
 * The header's pieces look like a security case's header's
 * (SecurityCaseHeaderLayout.ts) - the same number chip, title, buttons and
 * facts - so the two read as one product.
 *
 * Every margin, padding and inset that has a side names it by where the
 * line starts and ends (ms-, pe-, end-), not by left and right, so a page
 * drawn right to left mirrors the header whole.
 */

// The header's test ids.
export const EVENT_HEADER_TEST_IDS: {
  header: string;
  top: string;
  chips: string;
  state: string;
  duration: string;
  actions: string;
  buttons: string;
  quietActions: string;
  splitButton: string;
  track: string;
  facts: string;
  notice: string;
  scrollMark: string;
} = {
  header: "event-header",
  top: "event-header-top",
  chips: "event-header-chips",
  state: "event-header-state",
  duration: "event-header-duration",
  actions: "event-header-actions",
  buttons: "event-header-buttons",
  quietActions: "event-header-quiet-actions",
  splitButton: "event-header-split-button",
  track: "event-state-track",
  facts: "event-status-facts",
  notice: "event-header-notice",
  scrollMark: "event-header-scroll-mark",
};

/*
 * The card. It is the size container every rule below is read against, and
 * the ⋯'s place is pinned to its corner on a narrow header.
 */
export const EVENT_HEADER_CLASS_NAME: string =
  "relative rounded-xl border border-gray-200 bg-white shadow-sm [container-type:inline-size]";

// The number, the title, the actions and the state track.
export const EVENT_HEADER_TOP_SECTION_CLASS_NAME: string = "px-4 py-4 sm:px-5";

// The record's number: a security case's number chip.
export const EVENT_HEADER_NUMBER_CLASS_NAME: string =
  "inline-flex items-center rounded-md bg-gray-100 px-2 py-0.5 font-mono text-xs font-semibold text-gray-700";

/*
 * The title: a line of its own, as wide as the header, whole. A long title
 * wraps between its words, and a word longer than the header (an address)
 * wherever it must.
 */
export const EVENT_HEADER_TITLE_CLASS_NAME: string =
  "min-w-0 basis-full break-words text-xl font-semibold leading-snug text-gray-900 [overflow-wrap:anywhere]";

/*
 * Below this width the header is a phone's, or a narrow window's beside the
 * side menu: the buttons grow to fill their rows. The ⋯ goes to the corner
 * below whatever width the actions need beside the pills.
 */
export const EVENT_HEADER_PHONE_WIDTH_REM: number = 36;

/*
 * The widths the header can switch the actions beside the pills at, in rem,
 * smallest first, every 2rem: a header switches at most 32px later than its
 * buttons need. A header needs at least the first - a single button beside
 * a number and a state - and one that needs more than the last keeps its
 * buttons under the title at every width.
 */
export const EVENT_HEADER_BESIDE_WIDTHS_REM: ReadonlyArray<number> = [
  20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56,
  58, 60, 62, 64, 66, 68, 70, 72, 74, 76, 78, 80,
];

/*
 * The width of the window, in pixels, from which an event's page has its
 * right column (xl:grid-cols-3), with what the record affects at its top.
 * Narrower, that column is under the whole feed, and the header names the
 * monitors too.
 */
export const EVENT_PAGE_TWO_COLUMNS_FROM_PX: number = 1280;

/*
 * The classes of one width: each class, behind a container query for that
 * width - "[@container(min-width:44rem)]:grid".
 *
 * They are put together here, so the stylesheet is built with every one the
 * header can draw (Common/UI/esbuild-tailwind.js; Common/Tests/UI/
 * TailwindRuntimeClassesGuard.test.ts holds them to it): the top row's at
 * each width the actions can go beside the pills, the buttons' at a
 * phone's, and the facts' columns at each of their steps.
 *
 * tailwind-runtime-classes: [@container(min-width:{20..80..2}rem)]:{grid,grid-cols-[minmax(0,1fr)_auto],col-start-1,row-start-1,min-h-9,pe-0,col-span-2,row-start-2,col-start-2,w-auto,static,shrink-0}
 * tailwind-runtime-classes: [@container(min-width:36rem)]:{max-w-80,max-w-[22.25rem],flex-none,ms-0,max-w-full,justify-end}
 * tailwind-runtime-classes: [@container(min-width:{18,34,50,64}rem)]:grid-cols-{1..5}
 */
export function atContainerWidth(widthRem: number, classes: string): string {
  return classes
    .split(" ")
    .filter((className: string): boolean => {
      return className.length > 0;
    })
    .map((className: string): string => {
      return `[@container(min-width:${widthRem}rem)]:${className}`;
    })
    .join(" ");
}

export interface EventHeaderTopRowClassNames {
  // The number and pills, the title and the actions.
  row: string;
  chips: string;
  title: string;
  actions: string;
  // The ⋯'s place.
  morePlace: string;
}

/*
 * The top row, for the width the actions need beside the pills (or null:
 * never). Narrower than that, it wraps: the pills, the title on a line of
 * its own, then the actions on theirs, at the right, the ⋯ in the corner -
 * where the pills keep room for it. From that width it is a grid: the pills
 * and the actions on the first row, the title under both.
 */
export function getEventHeaderTopRowClassNames(data: {
  besideWidthRem: number | null;
  hasMore: boolean;
}): EventHeaderTopRowClassNames {
  const width: number | null = data.besideWidthRem;
  const beside: (classes: string) => string = (classes: string): string => {
    return width === null ? "" : atContainerWidth(width, classes);
  };
  const join: (...classNames: Array<string>) => string = (
    ...classNames: Array<string>
  ): string => {
    return classNames
      .filter((className: string): boolean => {
        return className.length > 0;
      })
      .join(" ");
  };

  return {
    row: join(
      "flex flex-wrap items-start gap-x-4 gap-y-2",
      beside("grid grid-cols-[minmax(0,1fr)_auto]"),
    ),
    chips: join(
      "flex w-full min-w-0 flex-wrap items-center gap-2",
      /*
       * As tall as the ⋯ in the corner, or the buttons beside the pills,
       * so they sit level with it; with neither, as tall as the pills.
       */
      data.hasMore ? "min-h-9 pe-11" : "",
      beside("col-start-1 row-start-1 min-h-9 pe-0"),
    ),
    title: join(
      EVENT_HEADER_TITLE_CLASS_NAME,
      beside("col-span-2 row-start-2"),
    ),
    actions: join(
      "ms-auto flex w-full max-w-full items-start justify-end gap-2",
      beside("col-start-2 row-start-1 w-auto"),
    ),
    morePlace: join("absolute end-4 top-4 sm:end-5", beside("static shrink-0")),
  };
}

/*
 * The buttons: they wrap among themselves, at the right, when the room they
 * have is too narrow for all of them in a row; the ⋯ beside them stays put.
 */
export const EVENT_HEADER_BUTTONS_CLASS_NAME: string =
  "flex min-w-0 max-w-full flex-auto flex-wrap items-center justify-end gap-2";

/*
 * What a reader can do besides moving the record - Declare Incident, Add
 * Note, Join call: after the buttons, each as wide as its words. On a
 * phone's header they are a row of their own under the buttons, the first
 * one's icon under the buttons' edge: the row fills its line from that much
 * before it (-ms-2.5, the room its words have around them).
 */
export const EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME: string = `-ms-2.5 flex min-w-0 grow basis-full flex-wrap items-center gap-x-1 ${atContainerWidth(
  EVENT_HEADER_PHONE_WIDTH_REM,
  "ms-0 max-w-full flex-none justify-end",
)}`;

export const EVENT_HEADER_QUIET_ACTION_CLASS_NAME: string =
  "inline-flex min-h-9 max-w-full select-none items-center gap-1.5 whitespace-nowrap rounded-md px-2.5 py-1 text-sm font-medium text-gray-600 transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

export const EVENT_HEADER_QUIET_ACTION_HOVER_CLASS_NAME: string =
  "hover:bg-gray-100 hover:text-gray-900";

export const getEventHeaderQuietActionClassName: (data: {
  isLocked: boolean;
}) => string = (data: { isLocked: boolean }): string => {
  return `${EVENT_HEADER_QUIET_ACTION_CLASS_NAME} ${getHandDrawnButtonStateClassName(
    {
      isLocked: data.isLocked,
      hoverClassName: EVENT_HEADER_QUIET_ACTION_HOVER_CLASS_NAME,
    },
  )}`;
};

/*
 * A button: as tall as a security case's, its main move in indigo. On a
 * phone's width it grows from its own width (flex-auto), so two that do not
 * both fit wrap onto rows of their own instead of each being cut to half a
 * row; wider, it keeps its own width, at most 20rem - room for the longest
 * of the header's own words in every language ("Отметить как
 * «Запланировано»", "علامت‌گذاری به‌عنوان زمان‌بندی‌شده"). Only a state's name
 * is ever longer (EVENT_HEADER_STATE_LABEL_CLASS_NAME), and its button grows
 * taller with it.
 */
export const EVENT_HEADER_BUTTON_CLASS_NAME: string = `inline-flex min-h-9 min-w-[7rem] max-w-full flex-auto select-none items-center justify-center gap-2 whitespace-nowrap rounded-md border px-3.5 py-1 text-sm font-semibold shadow-sm transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 ${atContainerWidth(
  EVENT_HEADER_PHONE_WIDTH_REM,
  "max-w-80 flex-none",
)}`;

/*
 * The words of a state button. A project names its states as it likes, so a
 * long one goes on to a second line, and on a phone to a third ("Als
 * Wiederherstellungsüberprüfung markieren"), instead of being cut: which
 * state the button moves the record into is what it is there to say, and a
 * phone has no pointer to read the rest by. What three lines do not hold is
 * cut, and the whole is the button's title.
 */
export const EVENT_HEADER_STATE_LABEL_CLASS_NAME: string =
  "line-clamp-3 whitespace-normal break-words";

// The wrapper a locked button's reason is reached through: laid out as the button is.
export const EVENT_HEADER_LOCKED_WRAPPER_CLASS_NAME: string = `inline-flex min-w-[7rem] max-w-full flex-auto rounded-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2 ${atContainerWidth(
  EVENT_HEADER_PHONE_WIDTH_REM,
  "max-w-80 flex-none",
)}`;

/*
 * The main state button and the chevron that opens the other states, joined
 * as one button in two parts: laid out as a button is, with the chevron's
 * 2.25rem on top of the longest the button itself can be. The menu's own box
 * is a flex box, so the chevron is exactly as tall as the button.
 */
export const EVENT_HEADER_SPLIT_CLASS_NAME: string = `flex min-w-[9.25rem] max-w-full flex-auto [&>div]:flex [&>div]:shrink-0 ${atContainerWidth(
  EVENT_HEADER_PHONE_WIDTH_REM,
  "max-w-[22.25rem] flex-none",
)}`;

// The main button beside its chevron: square where the two meet.
export const EVENT_HEADER_SPLIT_BUTTON_CLASS_NAME: string =
  "relative rounded-e-none focus-visible:z-10";

const EVENT_HEADER_SPLIT_CHEVRON_BASE_CLASS_NAME: string =
  "relative -ms-px inline-flex min-h-9 w-9 shrink-0 select-none items-center justify-center rounded-e-md border shadow-sm transition-colors duration-150 [@media(pointer:coarse)]:w-11 focus:outline-none focus-visible:z-10 focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

export const EVENT_HEADER_PRIMARY_BUTTON_CLASS_NAME: string =
  "border-indigo-600 bg-indigo-600 text-white";

export const EVENT_HEADER_PRIMARY_BUTTON_HOVER_CLASS_NAME: string =
  "hover:border-indigo-700 hover:bg-indigo-700";

export const EVENT_HEADER_NEUTRAL_BUTTON_CLASS_NAME: string =
  "border-gray-300 bg-white text-gray-700";

export const EVENT_HEADER_NEUTRAL_BUTTON_HOVER_CLASS_NAME: string =
  "hover:border-gray-400 hover:bg-gray-50 hover:text-gray-900";

/*
 * A header button, the main move in indigo, the others white. A locked one
 * keeps its colours, faded, with the not-allowed cursor and no hover - as
 * every locked button looks (getHandDrawnButtonStateClassName) - so the
 * reader still sees what comes next.
 */
export const getEventHeaderButtonClassName: (data: {
  isPrimary: boolean;
  isLocked: boolean;
}) => string = (data: { isPrimary: boolean; isLocked: boolean }): string => {
  return `${EVENT_HEADER_BUTTON_CLASS_NAME} ${
    data.isPrimary
      ? EVENT_HEADER_PRIMARY_BUTTON_CLASS_NAME
      : EVENT_HEADER_NEUTRAL_BUTTON_CLASS_NAME
  } ${getHandDrawnButtonStateClassName({
    isLocked: data.isLocked,
    hoverClassName: data.isPrimary
      ? EVENT_HEADER_PRIMARY_BUTTON_HOVER_CLASS_NAME
      : EVENT_HEADER_NEUTRAL_BUTTON_HOVER_CLASS_NAME,
  })}`;
};

/*
 * The chevron of the main state button, in the button's own colours, with a
 * line between the two so it reads as a part of its own.
 */
export const getEventHeaderSplitChevronClassName: (data: {
  isPrimary: boolean;
  isLocked: boolean;
}) => string = (data: { isPrimary: boolean; isLocked: boolean }): string => {
  return `${EVENT_HEADER_SPLIT_CHEVRON_BASE_CLASS_NAME} ${
    data.isPrimary
      ? `${EVENT_HEADER_PRIMARY_BUTTON_CLASS_NAME} border-s-indigo-400`
      : EVENT_HEADER_NEUTRAL_BUTTON_CLASS_NAME
  } ${getHandDrawnButtonStateClassName({
    isLocked: data.isLocked,
    hoverClassName: data.isPrimary
      ? "hover:bg-indigo-700"
      : EVENT_HEADER_NEUTRAL_BUTTON_HOVER_CLASS_NAME,
  })}`;
};

export const EVENT_HEADER_MORE_TRIGGER_CLASS_NAME: string =
  "inline-flex h-9 w-9 items-center justify-center rounded-md border border-gray-300 bg-white text-gray-500 shadow-sm transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

// The ⋯ under the pointer, while it can be pressed.
export const EVENT_HEADER_MORE_TRIGGER_HOVER_CLASS_NAME: string =
  "cursor-pointer hover:border-gray-400 hover:bg-gray-50 hover:text-gray-700";

// The ⋯, locked with the header.
export const getEventHeaderMoreTriggerClassName: (
  isLocked: boolean,
) => string = (isLocked: boolean): string => {
  return `${EVENT_HEADER_MORE_TRIGGER_CLASS_NAME} ${getHandDrawnButtonStateClassName(
    {
      isLocked: isLocked,
      hoverClassName: EVENT_HEADER_MORE_TRIGGER_HOVER_CLASS_NAME,
    },
  )}`;
};

/*
 * What the reader needs at a glance, as labelled facts on a grid that
 * follows the header's width: up to two columns on a phone, three beside
 * the side menu at 1024px, four from 50rem and five on a wide screen - in
 * as few rows as that allows, shared out evenly (getEventHeaderFactColumns):
 * four facts where three would fit are two rows of two, never three and one
 * left alone, and four on a wide screen share its width rather than leave a
 * column empty.
 */
export const EVENT_HEADER_FACT_COLUMN_STEPS: ReadonlyArray<{
  columns: number;
  widthRem: number;
}> = [
  { columns: 2, widthRem: 18 },
  { columns: 3, widthRem: 34 },
  { columns: 4, widthRem: 50 },
  { columns: 5, widthRem: 64 },
];

/*
 * Each fact is two rows of the grid - its label's, then its value's - and
 * lays its label and value on them (a subgrid), so the facts side by side
 * share their rows: a label that wraps ("INCIDENT COMMANDER" on a phone,
 * "VORFALL-KOMMANDANT") makes its row taller for all of them, every value
 * of the row starts on the same line, and every label sits right above its
 * value. The space between the rows of facts is the values' own (pb-4), so
 * the grid has no row gap and no bottom padding of its own.
 */
const EVENT_HEADER_FACTS_BASE_CLASS_NAME: string =
  "grid grid-cols-1 gap-x-6 border-t border-gray-100 px-4 pt-4 sm:px-5";

/*
 * The columns `count` facts take where at most `allowed` fit: the fewest
 * rows that width allows, the facts shared out evenly between them.
 */
export function getEventHeaderFactColumns(
  count: number,
  allowed: number,
): number {
  const most: number = Math.max(1, Math.min(count, allowed));
  const rows: number = Math.ceil(Math.max(1, count) / most);

  return Math.max(1, Math.ceil(count / rows));
}

export function getEventHeaderFactsClassName(factCount: number): string {
  const classNames: Array<string> = [EVENT_HEADER_FACTS_BASE_CLASS_NAME];
  let columnsBefore: number = 1;

  for (const step of EVENT_HEADER_FACT_COLUMN_STEPS) {
    const columns: number = getEventHeaderFactColumns(factCount, step.columns);

    // A width that changes nothing adds no rule.
    if (columns !== columnsBefore) {
      classNames.push(atContainerWidth(step.widthRem, `grid-cols-${columns}`));
      columnsBefore = columns;
    }
  }

  return classNames.join(" ");
}

/*
 * A fact: its label over its value, as a security case's facts and the stat
 * tiles say theirs - on the two rows of the facts' grid it spans.
 */
export const EVENT_HEADER_FACT_CLASS_NAME: string =
  "row-span-2 grid min-w-0 grid-rows-subgrid";

/*
 * The label, at the foot of its row: right above its value whether or not
 * the label beside it wraps. Its icon keeps to the first line of a label
 * that wraps.
 */
export const EVENT_HEADER_FACT_LABEL_CLASS_NAME: string =
  "flex items-start gap-1.5 self-end pb-1.5 text-xs font-medium uppercase tracking-wide text-gray-500";

export const EVENT_HEADER_FACT_LABEL_ICON_CLASS_NAME: string =
  "mt-px h-3.5 w-3.5 flex-shrink-0 text-gray-400";

// The label's words, beside its icon: wrapped, never cut short.
export const EVENT_HEADER_FACT_LABEL_TEXT_CLASS_NAME: string =
  "min-w-0 break-words";

// The value, and under it the space before the next row of facts.
export const EVENT_HEADER_FACT_VALUE_CLASS_NAME: string =
  "min-w-0 break-words pb-4 text-sm font-medium text-gray-900";

/*
 * A FACT WHOSE VALUE IS CHANGED RIGHT THERE (#10195): the commander's name,
 * which hands the role on. The value's control carries
 * EVENT_HEADER_FACT_EDITOR_ATTRIBUTE; while it is pointed at, focused from
 * the keyboard or open, a pencil fades in after the fact's label, so the
 * label and the name read as one thing to change. Decoration only: the
 * control's own name says what it does.
 */
export const EVENT_HEADER_FACT_EDITOR_ATTRIBUTE: string = "data-fact-editor";

export const EVENT_HEADER_EDITABLE_FACT_CLASS_NAME: string = "group/fact";

export const EVENT_HEADER_FACT_EDIT_HINT_CLASS_NAME: string =
  "mt-px h-3 w-3 flex-shrink-0 text-indigo-500 opacity-0 transition-opacity group-has-[[data-fact-editor]:hover]/fact:opacity-100 group-has-[[data-fact-editor]:focus-visible]/fact:opacity-100 group-has-[[data-fact-editor][aria-expanded=true]]/fact:opacity-100";

/*
 * The band at the foot of the header, by what it says: OneUptime AI's
 * (indigo), a warning (amber), a failure (red), or plain. A band, not a box:
 * it runs from edge to edge under a hairline, its corners the card's own.
 */
export type EventHeaderNoticeTone = "ai" | "warning" | "danger" | "neutral";

const NOTICE_BAND_CLASS_NAME: string =
  "rounded-b-[11px] border-t px-4 py-3.5 sm:px-5";

export const EVENT_HEADER_NOTICE_CLASS_NAMES: Record<
  EventHeaderNoticeTone,
  string
> = {
  ai: `${NOTICE_BAND_CLASS_NAME} border-indigo-100 bg-indigo-50/60`,
  warning: `${NOTICE_BAND_CLASS_NAME} border-amber-200 bg-amber-50/70`,
  danger: `${NOTICE_BAND_CLASS_NAME} border-red-100 bg-red-50/60`,
  neutral: `${NOTICE_BAND_CLASS_NAME} border-gray-100`,
};

/*
 * ---------------------------------------------------------------------------
 * How wide the header must be for the actions to sit beside the pills
 * ---------------------------------------------------------------------------
 * Worked out from what the header holds and how the reader's language spells
 * it, rather than measured, so the layout is decided before the header is
 * drawn and never jumps. Every figure leans wide - a header the estimate
 * overrates puts its buttons under the title a little early, one it
 * underrates would wrap them beside the pills - and was taken from the
 * header as Chromium draws it in Inter (14px semibold buttons, 13px pills,
 * a 12px monospace number).
 */

export interface EventHeaderActionWidthInput {
  label: string;
  hasIcon: boolean;
  // A menu's button (Open channel) adds its chevron.
  hasMenu?: boolean | undefined;
  // The main state button with the other states' chevron joined to it.
  isSplit?: boolean | undefined;
  // Words after an icon, with no border (EVENT_HEADER_QUIET_ACTION_CLASS_NAME).
  isQuiet?: boolean | undefined;
}

// How long, as the header draws it: "Ongoing for", then "59 minutes".
export interface EventHeaderDurationWords {
  label: string;
  value: string;
}

export interface EventHeaderWidthInput {
  // "#1042", "INC-42".
  identifier?: string | undefined;
  // The pills' words: the severity, Private.
  pills: Array<string>;
  /*
   * The state's pill, on a header narrower than `belowRem` (at every width
   * when that is null): wider, the strip of states says it.
   */
  statePill?: { text: string; belowRem: number | null } | undefined;
  // How long, in plain words after a clock.
  duration?: EventHeaderDurationWords | undefined;
  // Whether one of the pills shows an icon in its dot's place (Private).
  hasPillIcon?: boolean | undefined;
  actions: Array<EventHeaderActionWidthInput>;
  hasMore: boolean;
}

/*
 * The duration the header is laid out for, whatever it says now, so the
 * buttons keep their place as the time goes by: the longest of the first
 * hour, in which a record is worked on most. "23 hours, 59 minutes" beside
 * the same buttons goes on to a line of its own under the pills.
 */
export const EVENT_HEADER_USUAL_DURATION: Array<EventDurationPart> = [
  { count: 59, unit: "minute" },
];

/*
 * A mark drawn over or under the letter before it (a Devanagari virama, an
 * Arabic vowel sign) and an invisible joiner (Persian's zero-width
 * non-joiner) take no width of their own.
 */
const ZERO_WIDTH_CHARACTER: RegExp = /[\p{Mn}\p{Me}\p{Cf}]/u;
const WIDE_CHARACTER: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\u3000-\u303f\uff00-\uffef]/u;
const ARABIC_SCRIPT_CHARACTER: RegExp = /[\p{Script=Arabic}\p{Script=Hebrew}]/u;
const CYRILLIC_SCRIPT_CHARACTER: RegExp =
  /[\p{Script=Cyrillic}\p{Script=Greek}]/u;
const DEVANAGARI_CHARACTER: RegExp = /\p{Script=Devanagari}/u;
const SPACE_CHARACTER: RegExp = /\s/u;

/*
 * A text's width in ems, by script, each a little wider than the script's
 * letters are drawn on average, so a long label never comes out short: a
 * CJK character is a whole em; an Arabic or Persian letter 0.75 (its shapes
 * vary more than Latin's); a Cyrillic one 0.68; a Devanagari letter 0.6; a
 * space about a third; a mark or a joiner nothing; and anything else - a
 * Latin letter, a digit - 0.65.
 */
export function estimateTextWidthEm(text: string): number {
  let width: number = 0;

  for (const character of Array.from(text)) {
    if (ZERO_WIDTH_CHARACTER.test(character)) {
      continue;
    }

    if (WIDE_CHARACTER.test(character)) {
      width += 1.05;
    } else if (ARABIC_SCRIPT_CHARACTER.test(character)) {
      width += 0.75;
    } else if (CYRILLIC_SCRIPT_CHARACTER.test(character)) {
      width += 0.68;
    } else if (DEVANAGARI_CHARACTER.test(character)) {
      width += 0.6;
    } else if (SPACE_CHARACTER.test(character)) {
      width += 0.32;
    } else {
      width += 0.65;
    }
  }

  return width;
}

const BUTTON_FONT_SIZE_PX: number = 14;
// px-3.5 on each side and the 1px border.
const BUTTON_PADDING_PX: number = 30;
// The icon and the gap after it.
const BUTTON_ICON_PX: number = 24;
// A menu's chevron and the gap before it.
const BUTTON_MENU_CHEVRON_PX: number = 22;
const BUTTON_MIN_WIDTH_PX: number = 112;
const BUTTON_MAX_WIDTH_PX: number = 320;
// The chevron joined to the main state button (w-9).
const SPLIT_CHEVRON_WIDTH_PX: number = 36;
// px-2.5 on each side, and the icon with the gap after it.
const QUIET_ACTION_PADDING_PX: number = 20;
const QUIET_ACTION_ICON_PX: number = 22;
const MORE_BUTTON_WIDTH_PX: number = 36;
const GAP_PX: number = 8;
const ROW_GAP_PX: number = 16;
const PILL_FONT_SIZE_PX: number = 13;
// The dot (or icon), the gap after it and the pill's padding.
const PILL_EXTRAS_PX: number = 28;
const PILL_ICON_EXTRA_PX: number = 5;
// The clock before how long, and the gap after it.
const DURATION_FONT_SIZE_PX: number = 14;
const DURATION_ICON_PX: number = 22;
// Between its label and its value (gap-1.5).
const DURATION_GAP_PX: number = 6;
const NUMBER_CHARACTER_PX: number = 7.8;
const NUMBER_PADDING_PX: number = 16;
// The header's own padding (sm:px-5) and a margin for rounding.
const HEADER_PADDING_PX: number = 40;
const SAFETY_MARGIN_PX: number = 16;
const PX_PER_REM: number = 16;

export function estimateEventHeaderButtonWidthPx(
  action: EventHeaderActionWidthInput,
): number {
  const words: number =
    estimateTextWidthEm(action.label) * BUTTON_FONT_SIZE_PX +
    (action.hasMenu ? BUTTON_MENU_CHEVRON_PX : 0);

  if (action.isQuiet) {
    return (
      words +
      QUIET_ACTION_PADDING_PX +
      (action.hasIcon ? QUIET_ACTION_ICON_PX : 0)
    );
  }

  const width: number =
    words + BUTTON_PADDING_PX + (action.hasIcon ? BUTTON_ICON_PX : 0);

  return (
    Math.min(BUTTON_MAX_WIDTH_PX, Math.max(BUTTON_MIN_WIDTH_PX, width)) +
    (action.isSplit ? SPLIT_CHEVRON_WIDTH_PX : 0)
  );
}

export function estimateEventHeaderChipsWidthPx(
  input: Pick<
    EventHeaderWidthInput,
    "identifier" | "pills" | "hasPillIcon" | "duration"
  >,
): number {
  const pieces: Array<number> = [];

  if (input.identifier) {
    pieces.push(
      Array.from(input.identifier).length * NUMBER_CHARACTER_PX +
        NUMBER_PADDING_PX,
    );
  }

  for (const pill of input.pills) {
    pieces.push(estimateTextWidthEm(pill) * PILL_FONT_SIZE_PX + PILL_EXTRAS_PX);
  }

  if (input.hasPillIcon) {
    pieces.push(PILL_ICON_EXTRA_PX);
  }

  if (input.duration) {
    pieces.push(
      DURATION_ICON_PX +
        estimateTextWidthEm(input.duration.label) * DURATION_FONT_SIZE_PX +
        DURATION_GAP_PX +
        estimateTextWidthEm(input.duration.value) * DURATION_FONT_SIZE_PX,
    );
  }

  return (
    pieces.reduce((sum: number, piece: number): number => {
      return sum + piece;
    }, 0) +
    Math.max(0, pieces.length - 1) * GAP_PX
  );
}

export function estimateEventHeaderActionsWidthPx(
  input: Pick<EventHeaderWidthInput, "actions" | "hasMore">,
): number {
  const widths: Array<number> = input.actions.map(
    (action: EventHeaderActionWidthInput): number => {
      return estimateEventHeaderButtonWidthPx(action);
    },
  );

  if (input.hasMore) {
    widths.push(MORE_BUTTON_WIDTH_PX);
  }

  return (
    widths.reduce((sum: number, width: number): number => {
      return sum + width;
    }, 0) +
    Math.max(0, widths.length - 1) * GAP_PX
  );
}

/*
 * The header width, in rem, from which the actions sit beside the pills:
 * the smallest of EVENT_HEADER_BESIDE_WIDTHS_REM that holds the pills, the
 * buttons and the ⋯ on one row - or null when even the widest does not, and
 * the buttons stay under the title. A header with no actions has nothing to
 * place: null.
 */
export function getEventHeaderActionsBesideWidth(
  input: EventHeaderWidthInput,
): number | null {
  if (input.actions.length === 0 && !input.hasMore) {
    return null;
  }

  const { statePill }: EventHeaderWidthInput = input;
  const actionsPx: number =
    ROW_GAP_PX +
    estimateEventHeaderActionsWidthPx(input) +
    HEADER_PADDING_PX +
    SAFETY_MARGIN_PX;

  for (const widthRem of EVENT_HEADER_BESIDE_WIDTHS_REM) {
    const hasStatePill: boolean =
      statePill !== undefined &&
      (statePill.belowRem === null || widthRem < statePill.belowRem);
    const chipsPx: number = estimateEventHeaderChipsWidthPx({
      ...input,
      pills: hasStatePill ? [statePill!.text, ...input.pills] : input.pills,
    });

    if (widthRem * PX_PER_REM >= chipsPx + actionsPx) {
      return widthRem;
    }
  }

  return null;
}
