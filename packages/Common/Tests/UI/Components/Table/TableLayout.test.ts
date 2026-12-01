import { describe, expect, test } from "@jest/globals";
import {
  TABLE_ACTIONS_CONTENT_CLASS_NAME,
  TABLE_BODY_CELL_CLASS_NAME,
  TABLE_CARD_LIST_ITEM_CLASS_NAME,
  TABLE_CELL_CONTENT_ALIGN_CLASS_NAME,
  TABLE_CELL_EDGE_PADDING_LEFT_CLASS_NAME,
  TABLE_CELL_EDGE_PADDING_RIGHT_CLASS_NAME,
  TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES,
  TABLE_CELL_INNER_PADDING_LEFT_CLASS_NAME,
  TABLE_CELL_INNER_PADDING_RIGHT_CLASS_NAME,
  TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME,
  TABLE_CELL_MAX_WIDTH_CLASS_NAME,
  TABLE_CELL_PART_LINE_CLASS_NAME,
  TABLE_CELL_TEXT_CLASS_NAME,
  TABLE_CELL_TRUNCATE_CLASS_NAMES,
  TABLE_CLASS_NAME,
  TABLE_CLICKABLE_ROW_CLASS_NAME,
  TABLE_DRAG_HANDLE_CELL_CLASS_NAME,
  TABLE_FOOTER_BLEED_CLASS_NAME,
  TABLE_HEADER_CELL_CLASS_NAME,
  TABLE_HEADER_CONTENT_CLASS_NAME,
  TABLE_HEADER_SELECT_CELL_CLASS_NAME,
  TABLE_LIST_ATTRIBUTE,
  TABLE_LIST_ITEM_CLASS_NAME,
  TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME,
  TABLE_SHRINKABLE_ATTRIBUTE,
  TABLE_MOBILE_FIELD_CLASS_NAME,
  TABLE_MOBILE_FIELD_NAME_CLASS_NAME,
  TABLE_MOBILE_FIELD_VALUE_CLASS_NAME,
  TABLE_MOBILE_ROW_CLASS_NAME,
  TABLE_MOBILE_SELECTED_ROW_CLASS_NAME,
  TABLE_PRIMARY_CELL_TEXT_CLASS_NAME,
  TABLE_ROW_CLASS_NAME,
  TABLE_ROW_RULE_CLASS_NAME,
  TABLE_SCROLL_BOX_CLASS_NAME,
  TABLE_SELECT_CELL_CLASS_NAME,
  TABLE_SELECTED_ROW_CLASS_NAME,
  TABLE_SORT_ARROW_CLASS_NAME,
  TABLE_SORT_BUTTON_CLASS_NAME,
  TABLE_SORT_HINT_CLASS_NAME,
  TABLE_SORTED_COLUMN_CLASS_NAME,
  TABLE_STICKY_END_BODY_CELL_CLASS_NAME,
  TABLE_STICKY_END_HEADER_CELL_CLASS_NAME,
  TABLE_STICKY_HEADER_CELL_CLASS_NAME,
  TABLE_STICKY_HEADER_TOP_CLASS_NAME,
  TABLE_STUCK_END_CELL_CLASS_NAME,
  TABLE_UNSTUCK_END_CELL_CLASS_NAME,
  TABLE_UNSORTED_COLUMN_CLASS_NAME,
  TABLE_WRAP_CELL_MIN_WIDTH_CLASS_NAME,
  TableCellPosition,
  getTableCellPaddingClassName,
  hasMaxWidthClassName,
  hasMinWidthClassName,
} from "../../../../UI/Components/Table/TableLayout";
import { TABLE_EMPTY_VALUE_TEST_ID } from "../../../../UI/Components/Table/TableEmptyValue";

/*
 * The table's look, held class by class (Common/UI/Components/Table/
 * TableLayout.ts). Every table in the product draws with these strings, so
 * each rule the redesign set out - a quiet one-line header, rows in the
 * reading size on a 24px line, a hairline between rows, 24px between columns
 * and at the row's ends, a value cut short only with an ellipsis, the
 * Actions column in sight - is pinned here, where a change to one of them
 * fails by name.
 */

type TokensFunction = (className: string) => Array<string>;

const tokens: TokensFunction = (className: string): Array<string> => {
  return className.split(" ").filter((token: string): boolean => {
    return token.length > 0;
  });
};

// The utility a token applies, after its variants.
type UtilityFunction = (token: string) => string;

const utilityOf: UtilityFunction = (token: string): string => {
  let depth: number = 0;
  let lastColon: number = -1;

  for (let index: number = 0; index < token.length; index++) {
    const character: string = token.charAt(index);

    if (character === "[") {
      depth++;
    } else if (character === "]") {
      depth--;
    } else if (character === ":" && depth === 0) {
      lastColon = index;
    }
  }

  return token.slice(lastColon + 1);
};

/*
 * Utilities of one kind written twice on one element: which one wins is the
 * stylesheet's order, not the order they are written in. Plain (unprefixed)
 * tokens only - a hover: colour beside a resting one is the point of it.
 */
type ConflictsFunction = (
  className: string,
  prefixes: Array<string>,
) => Array<string>;

const conflictsOf: ConflictsFunction = (
  className: string,
  prefixes: Array<string>,
): Array<string> => {
  const plain: Array<string> = tokens(className).filter(
    (token: string): boolean => {
      return utilityOf(token) === token;
    },
  );

  return prefixes.filter((prefix: string): boolean => {
    return (
      plain.filter((token: string): boolean => {
        return token.startsWith(prefix);
      }).length > 1
    );
  });
};

const TEXT_COLOUR_PREFIXES: Array<string> = ["text-gray-", "text-indigo-"];

describe("the table and its rules", () => {
  test("separate borders, so a sticky cell's rule moves with it", () => {
    expect(tokens(TABLE_CLASS_NAME)).toEqual([
      "min-w-full",
      "border-separate",
      "border-spacing-0",
    ]);
  });

  test("the hairline between rows is the detail card's: border-gray-100, under the row", () => {
    expect(tokens(TABLE_ROW_RULE_CLASS_NAME)).toEqual([
      "border-b",
      "border-gray-100",
    ]);
  });
});

describe("a cell's padding", () => {
  const CASES: Array<[string, TableCellPosition, string]> = [
    ["first", { isFirst: true, isLast: false }, "pl-6 pr-3"],
    ["middle", { isFirst: false, isLast: false }, "pl-3 pr-3"],
    ["last", { isFirst: false, isLast: true }, "pl-3 pr-6"],
    ["only", { isFirst: true, isLast: true }, "pl-6 pr-6"],
  ];

  test.each(CASES)(
    "the %s cell of a row",
    (_label: string, position: TableCellPosition, expected: string) => {
      expect(getTableCellPaddingClassName(position)).toBe(expected);
    },
  );

  test("the row's ends line up with the card's text (24px), and two columns sit 24px apart (12px + 12px)", () => {
    expect(TABLE_CELL_EDGE_PADDING_LEFT_CLASS_NAME).toBe("pl-6");
    expect(TABLE_CELL_EDGE_PADDING_RIGHT_CLASS_NAME).toBe("pr-6");
    expect(TABLE_CELL_INNER_PADDING_LEFT_CLASS_NAME).toBe("pl-3");
    expect(TABLE_CELL_INNER_PADDING_RIGHT_CLASS_NAME).toBe("pr-3");
  });
});

describe("the header row", () => {
  test("a quiet band: the names small, grey and medium, never shouting", () => {
    const headerTokens: Array<string> = tokens(TABLE_HEADER_CELL_CLASS_NAME);

    expect(headerTokens).toEqual(
      expect.arrayContaining([
        "border-y",
        "border-gray-200",
        "bg-gray-50",
        "text-xs",
        "font-medium",
        "text-gray-500",
        "text-left",
      ]),
    );

    for (const loud of [
      "uppercase",
      "tracking-wide",
      "tracking-wider",
      "font-semibold",
      "font-bold",
      "text-gray-900",
      "text-sm",
    ]) {
      expect([loud, headerTokens.includes(loud)]).toEqual([loud, false]);
    }
  });

  test("a column's name never breaks over two lines ('Incident Number')", () => {
    expect(tokens(TABLE_HEADER_CONTENT_CLASS_NAME)).toEqual(
      expect.arrayContaining(["whitespace-nowrap", "flex", "w-full", "py-2.5"]),
    );
  });

  test("the select-all box sits on the band's 36px line", () => {
    expect(tokens(TABLE_HEADER_SELECT_CELL_CLASS_NAME)).toEqual(
      expect.arrayContaining(["py-1.5", "w-px", "whitespace-nowrap"]),
    );
  });

  test("the header sticks under the page's top bar, read from MasterPage's --app-header-height", () => {
    expect(TABLE_STICKY_HEADER_TOP_CLASS_NAME).toBe(
      "top-[var(--app-header-height,0px)]",
    );
    expect(tokens(TABLE_STICKY_HEADER_CELL_CLASS_NAME)).toEqual([
      "sticky",
      "top-[var(--app-header-height,0px)]",
      "z-[2]",
    ]);
  });

  test("the sort button's colours never fight: sorted is gray-900, unsorted grey until pointed at", () => {
    expect(
      conflictsOf(
        `${TABLE_SORT_BUTTON_CLASS_NAME} ${TABLE_SORTED_COLUMN_CLASS_NAME}`,
        TEXT_COLOUR_PREFIXES,
      ),
    ).toEqual([]);
    expect(
      conflictsOf(
        `${TABLE_SORT_BUTTON_CLASS_NAME} ${TABLE_UNSORTED_COLUMN_CLASS_NAME}`,
        TEXT_COLOUR_PREFIXES,
      ),
    ).toEqual([]);
    expect(tokens(TABLE_SORTED_COLUMN_CLASS_NAME)).toEqual(["text-gray-900"]);
    expect(tokens(TABLE_UNSORTED_COLUMN_CLASS_NAME)).toEqual([
      "text-gray-500",
      "hover:text-gray-900",
    ]);
    // Keyboard focus is ringed inside the cell, so the band never clips it.
    expect(tokens(TABLE_SORT_BUTTON_CLASS_NAME)).toEqual(
      expect.arrayContaining([
        "focus-visible:ring-2",
        "focus-visible:ring-inset",
        "group/sort",
      ]),
    );
  });

  test("the sorted column's arrow is small and in the reading colour; the hint only shows under the pointer or focus", () => {
    expect(tokens(TABLE_SORT_ARROW_CLASS_NAME)).toEqual(
      expect.arrayContaining(["h-3.5", "w-3.5", "flex-none"]),
    );
    expect(tokens(TABLE_SORT_HINT_CLASS_NAME)).toEqual(
      expect.arrayContaining([
        "opacity-0",
        "group-hover/sort:opacity-100",
        "group-focus-visible/sort:opacity-100",
      ]),
    );
  });
});

describe("a row and its cells", () => {
  test("a row is white (so a sticky cell can take its colour) and lights up under the pointer", () => {
    expect(tokens(TABLE_ROW_CLASS_NAME)).toEqual(
      expect.arrayContaining(["bg-white", "hover:bg-gray-50"]),
    );
  });

  test("a ticked row keeps its wash and does not flash grey under the pointer", () => {
    const selected: Array<string> = tokens(TABLE_SELECTED_ROW_CLASS_NAME);

    expect(selected).toContain("bg-indigo-50");
    expect(selected).not.toContain("hover:bg-gray-50");
    expect(selected).not.toContain("bg-white");
  });

  test("a row that opens its record takes the pointer's hand", () => {
    expect(TABLE_CLICKABLE_ROW_CLASS_NAME).toBe("cursor-pointer");
  });

  test("a value is in the reading size on a 24px line, from the row's top", () => {
    expect(tokens(TABLE_BODY_CELL_CLASS_NAME)).toEqual([
      "py-3",
      // 8px instead of 12 above and below for a person who likes compact rows.
      "[[data-density=compact]_&]:py-2",
      "align-top",
      "text-sm",
      "leading-6",
    ]);
  });

  test("a value's words are regular gray-700; the row's name is medium gray-900; neither fights the other", () => {
    expect(tokens(TABLE_CELL_TEXT_CLASS_NAME)).toEqual([
      "font-normal",
      "text-gray-700",
    ]);
    expect(tokens(TABLE_PRIMARY_CELL_TEXT_CLASS_NAME)).toEqual([
      "font-medium",
      "text-gray-900",
    ]);
    expect(
      conflictsOf(
        `${TABLE_BODY_CELL_CLASS_NAME} ${TABLE_CELL_TEXT_CLASS_NAME}`,
        [...TEXT_COLOUR_PREFIXES, "font-"],
      ),
    ).toEqual([]);
    expect(
      conflictsOf(
        `${TABLE_BODY_CELL_CLASS_NAME} ${TABLE_PRIMARY_CELL_TEXT_CLASS_NAME}`,
        [...TEXT_COLOUR_PREFIXES, "font-"],
      ),
    ).toEqual([]);
    // The old cells' medium gray-500 is gone.
    expect(TABLE_CELL_TEXT_CLASS_NAME).not.toContain("text-gray-500");
  });

  test("a row of one line is 48px: 12px above and below the 24px line", () => {
    expect(TABLE_BODY_CELL_CLASS_NAME).toContain("py-3");
    expect(TABLE_BODY_CELL_CLASS_NAME).toContain("leading-6");
    // The 28px grip: 10px above and below.
    expect(tokens(TABLE_DRAG_HANDLE_CELL_CLASS_NAME)).toContain("py-2.5");
    // The select box on the row's 24px line.
    expect(tokens(TABLE_SELECT_CELL_CLASS_NAME)).toContain("py-3");
    // The 30px buttons centred on the 24px line.
    expect(tokens(TABLE_ACTIONS_CONTENT_CLASS_NAME)).toEqual([
      "-my-[3px]",
      "leading-none",
    ]);
  });
});

describe("a value too long for its column", () => {
  test("is capped at a fixed length (a percentage holds nothing back in a table)", () => {
    expect(TABLE_CELL_MAX_WIDTH_CLASS_NAME).toBe("max-w-[20rem]");
  });

  test("is cut short only together with the clip and the ellipsis (#3585)", () => {
    const truncate: Array<string> = tokens(TABLE_CELL_TRUNCATE_CLASS_NAMES);

    expect(truncate).toEqual(
      expect.arrayContaining(["overflow-x-clip", "text-ellipsis"]),
    );
    // A clip in one direction: a pill's ring and a focus ring still show.
    expect(truncate).not.toContain("overflow-hidden");
    expect(truncate).not.toContain("truncate");
  });

  test("a record's link is laid out as a line of text, matched on its exact class only", () => {
    expect(tokens(TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES)).toEqual([
      "[&_span[class=flex]]:inline",
      "[&_span[class=flex]>div]:inline-block",
      "[&_span[class=flex]>div]:align-middle",
    ]);
    expect(TABLE_CELL_TRUNCATE_CLASS_NAMES).toContain(
      TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES,
    );
  });

  test("a one-line value's own text-sm span sits on the row's 24px line; a pill or an avatar keeps its own height", () => {
    /*
     * <span className="text-sm font-mono">router</span> brought text-sm's
     * 20px line into the row's 24px one, and set at its top stood 2px above
     * the values beside it. Only a part laid out as text gets the row's
     * line: an inline-flex pill or an inline-block avatar is left out.
     */
    expect(TABLE_CELL_PART_LINE_CLASS_NAME).toBe(
      "[&>:is(span,p,div,a):not([class*=inline-])]:leading-6",
    );
    expect(tokens(TABLE_CELL_TRUNCATE_CLASS_NAMES)).toContain(
      TABLE_CELL_PART_LINE_CLASS_NAME,
    );
  });

  test("an item of a list in a cell keeps to its line, with the same link layout", () => {
    expect(tokens(TABLE_LIST_ITEM_CLASS_NAME)).toEqual([
      "flow-root",
      "overflow-x-clip",
      "text-ellipsis",
      "whitespace-nowrap",
      ...tokens(TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME),
      ...tokens(TABLE_CELL_INLINE_RECORD_LINK_CLASS_NAMES),
    ]);
  });

  /*
   * A resource's link starts flush with its item, and its focus ring is
   * drawn just outside it: the item's sideways clip cut the ring's start
   * side off (the left in English, the right in Persian), and both sides of
   * a name that fills the column (#6862). The item clips a ring's width
   * outside its words: padded by 3px and pulled back out by 3px, so its
   * words, its "..." and its room in the column do not move.
   */
  test("an item of a list clips a ring's width outside its words, without moving them", () => {
    expect(tokens(TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME)).toEqual([
      "-mx-[3px]",
      "px-[3px]",
    ]);
    expect(tokens(TABLE_LIST_ITEM_CLASS_NAME)).toEqual(
      expect.arrayContaining(["-mx-[3px]", "px-[3px]"]),
    );

    // The padding and the pull back are the same width, start and end.
    const padding: RegExpMatchArray | null =
      TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME.match(/(?:^|\s)px-\[(\d+)px\]/);
    const pull: RegExpMatchArray | null =
      TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME.match(/(?:^|\s)-mx-\[(\d+)px\]/);

    expect(padding?.[1]).toBeDefined();
    expect(pull?.[1]).toBe(padding?.[1]);
    // As wide as a focus ring: Chrome's is two pixels, drawn outside.
    expect(Number(padding?.[1])).toBeGreaterThanOrEqual(2);
    // Never one side alone, which would move the words.
    for (const oneSide of [
      "pl-",
      "pr-",
      "ps-",
      "pe-",
      "ml-",
      "mr-",
      "ms-",
      "me-",
    ]) {
      expect(TABLE_LIST_ITEM_RING_ROOM_CLASS_NAME).not.toContain(oneSide);
    }
  });

  /*
   * The cell's own value box clipped at its edges too, cutting the room
   * the items keep for the ring off again: a cell whose value is a list
   * leaves the clip to its items, each of which cuts its own line short.
   * Any other value is clipped by its box, as before.
   */
  test("a cell whose value is a list leaves the clip to its items; any other value keeps its clip", () => {
    expect(TABLE_LIST_ATTRIBUTE).toBe("data-table-list");
    expect(TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME).toBe(
      `[&:has(>[${TABLE_LIST_ATTRIBUTE}])]:overflow-x-visible`,
    );
    expect(tokens(TABLE_CELL_TRUNCATE_CLASS_NAMES)).toEqual(
      expect.arrayContaining([
        "overflow-x-clip",
        TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME,
      ]),
    );
    // Only for a list: never for a pill, a person or another shrinking part.
    expect(TABLE_CELL_LIST_LEAVES_CLIP_CLASS_NAME).not.toContain(
      TABLE_SHRINKABLE_ATTRIBUTE,
    );
  });

  /*
   * truncate clips an item all round (overflow-hidden). A resource's link
   * with its icon (the Dashboard's RecordLinkName) is a box as tall as the
   * item's line, and its focus ring - drawn just outside it - would be
   * clipped away whole: a keyboard on a row's Affected Resources could not
   * see which resource it was on. Clipped across only, as a cell's own
   * value is, the ring shows above and below it. overflow-hidden also made
   * the item a box of its own for what it holds, which a clip does not:
   * flow-root keeps that, so a block's margins inside an item stay in it.
   */
  test("an item of a list in a cell clips across only, so a link's focus ring above and below it shows", () => {
    const itemTokens: Array<string> = tokens(TABLE_LIST_ITEM_CLASS_NAME);

    for (const clipsAllRound of [
      "truncate",
      "overflow-hidden",
      "overflow-clip",
      "overflow-y-hidden",
      "overflow-y-clip",
      "overflow-y-auto",
    ]) {
      expect(itemTokens).not.toContain(clipsAllRound);
    }

    // Still cut at the column's edge, in "...", on one line.
    expect(itemTokens).toContain("overflow-x-clip");
    expect(itemTokens).toContain("text-ellipsis");
    expect(itemTokens).toContain("whitespace-nowrap");

    // Still a box of its own, as overflow-hidden made it.
    expect(itemTokens).toContain("flow-root");

    // As a cell's own value is clipped.
    expect(tokens(TABLE_CELL_TRUNCATE_CLASS_NAMES)).toContain(
      "overflow-x-clip",
    );
  });

  test("what a cell holds sits at the top of its line, and a column of prose is never squeezed below 10rem", () => {
    expect(TABLE_CELL_CONTENT_ALIGN_CLASS_NAME).toBe("[&>*]:align-top");
    expect(TABLE_WRAP_CELL_MIN_WIDTH_CLASS_NAME).toBe("min-w-[10rem]");
  });
});

describe("hasMaxWidthClassName", () => {
  const CASES: Array<[string | undefined, boolean]> = [
    [undefined, false],
    ["", false],
    ["text-sm text-gray-900", false],
    ["min-w-[12rem]", false],
    ["max-w-xs", true],
    ["max-w-[10rem] 2xl:max-w-[18rem]", true],
    ["text-xs 2xl:max-w-[18rem]", true],
    ["[&>div]:max-w-sm", true],
    ["maximum", false],
  ];

  test.each(CASES)(
    "%p names a cap: %p",
    (value: string | undefined, expected: boolean) => {
      expect(hasMaxWidthClassName(value)).toBe(expected);
    },
  );
});

describe("hasMinWidthClassName", () => {
  const CASES: Array<[string | undefined, boolean]> = [
    [undefined, false],
    ["", false],
    ["text-sm text-gray-900", false],
    ["max-w-sm", false],
    ["min-w-[12rem]", true],
    ["max-w-sm min-w-[12rem]", true],
    ["md:min-w-0", true],
    ["[&>div]:min-w-0", true],
    ["minimum", false],
  ];

  test.each(CASES)(
    "%p names a floor: %p",
    (value: string | undefined, expected: boolean) => {
      expect(hasMinWidthClassName(value)).toBe(expected);
    },
  );
});

describe("the Actions column", () => {
  test("its cells stick at the table's right edge, as opaque as their row", () => {
    expect(tokens(TABLE_STICKY_END_BODY_CELL_CLASS_NAME)).toEqual([
      "sticky",
      "right-0",
      "z-[1]",
      "bg-inherit",
    ]);
  });

  test("its header sticks above them", () => {
    expect(tokens(TABLE_STICKY_END_HEADER_CELL_CLASS_NAME)).toEqual([
      "sticky",
      "right-0",
      "z-[3]",
    ]);
  });

  test("ruled off and shadowed from the cells passing under it, while the rows scroll", () => {
    const stuck: Array<string> = tokens(TABLE_STUCK_END_CELL_CLASS_NAME);

    expect(stuck).toEqual(
      expect.arrayContaining(["border-l", "border-s-gray-200"]),
    );
    expect(
      stuck.some((token: string): boolean => {
        return token.startsWith("shadow-[");
      }),
    ).toBe(true);
  });

  test("transparent rather than absent once nothing passes under it, so the scroll end stays put", () => {
    expect(tokens(TABLE_UNSTUCK_END_CELL_CLASS_NAME)).toEqual([
      "border-l",
      "border-s-transparent",
    ]);
  });
});

describe("a row on a phone", () => {
  test("a field whose value is only the quiet dash is left out, whoever drew the dash", () => {
    expect(tokens(TABLE_MOBILE_FIELD_CLASS_NAME)).toEqual([
      "flex",
      "flex-col",
      "[&:has(>dd>[data-testid=table-empty-value]:only-child)]:hidden",
    ]);
    // The mark it looks for is the one TableEmptyValue draws.
    expect(TABLE_MOBILE_FIELD_CLASS_NAME).toContain(
      `[data-testid=${TABLE_EMPTY_VALUE_TEST_ID}]`,
    );
  });

  test("is a card of names over values, as a detail card writes its fields", () => {
    expect(tokens(TABLE_MOBILE_ROW_CLASS_NAME)).toEqual(
      expect.arrayContaining(["bg-white", "px-5", "py-4"]),
    );
    expect(tokens(TABLE_MOBILE_FIELD_NAME_CLASS_NAME)).toEqual([
      "text-xs",
      "font-medium",
      "text-gray-500",
    ]);
    expect(tokens(TABLE_MOBILE_FIELD_VALUE_CLASS_NAME)).toEqual(
      expect.arrayContaining([
        "text-sm",
        "leading-6",
        "text-gray-900",
        "break-words",
        "min-w-0",
      ]),
    );
  });

  /*
   * A card has no column to keep to and no pointer to show a name cut short
   * in full: the alerts list named an alert's monitor only in Affected
   * Resources, and a phone read "oneuptime-test - High Node Memory
   * Utili..." and no more. An item of a list runs onto the next line
   * instead, and a name with no place to break breaks anywhere rather than
   * push the card past the screen's edge.
   */
  test("an item of a list in a card runs onto the next line, never cut short", () => {
    expect(tokens(TABLE_CARD_LIST_ITEM_CLASS_NAME)).toEqual([
      "[overflow-wrap:anywhere]",
    ]);

    for (const cut of [
      "truncate",
      "whitespace-nowrap",
      "overflow-hidden",
      "text-ellipsis",
      "line-clamp-1",
    ]) {
      expect(tokens(TABLE_CARD_LIST_ITEM_CLASS_NAME)).not.toContain(cut);
    }

    // A row's cell still keeps each item to its line.
    expect(tokens(TABLE_LIST_ITEM_CLASS_NAME)).toContain("whitespace-nowrap");
    expect(tokens(TABLE_LIST_ITEM_CLASS_NAME)).toContain("text-ellipsis");
  });
});

describe("the table reaches its card's edges, on a phone too", () => {
  /*
   * A phone's cards were inset 16px inside the card's padding: their names
   * stood 16px right of the card's title and filters, their rules and a
   * ticked card's wash stopped short of the card's edges, and their values
   * had 32px less room. The table's box and its footer reach through the
   * card's padding - 20px on a phone, 24px from md up, as a card's ruled body
   * does - and a row pads its text back to where the card's own starts.
   */
  test("the box reaches through a card's padding at every width", () => {
    expect(tokens(TABLE_SCROLL_BOX_CLASS_NAME)).toEqual([
      "relative",
      "-mx-5",
      "md:-mx-6",
    ]);
  });

  test("so does the footer, to the card's bottom edge", () => {
    expect(tokens(TABLE_FOOTER_BLEED_CLASS_NAME)).toEqual([
      "-mx-5",
      "-mb-6",
      "md:-mx-6",
    ]);
  });

  test("a phone's card pads its text back to the card's own 20px", () => {
    expect(tokens(TABLE_MOBILE_ROW_CLASS_NAME)).toContain("px-5");
    expect(tokens(TABLE_MOBILE_ROW_CLASS_NAME)).not.toContain("px-4");
    // From md up the row's first cell does so at 24px, as before.
    expect(getTableCellPaddingClassName({ isFirst: true, isLast: false })).toBe(
      "pl-6 pr-3",
    );
  });
});

describe("a ticked card on a phone", () => {
  test("its wash takes the white's place, with the card's own padding", () => {
    const selected: Array<string> = tokens(
      TABLE_MOBILE_SELECTED_ROW_CLASS_NAME,
    );

    expect(selected).toContain("bg-indigo-50");
    // bg-white is painted with !important in the dark theme: never both.
    expect(selected).not.toContain("bg-white");
    expect(
      selected.filter((token: string): boolean => {
        return token !== "bg-indigo-50";
      }),
    ).toEqual(
      tokens(TABLE_MOBILE_ROW_CLASS_NAME).filter((token: string): boolean => {
        return token !== "bg-white";
      }),
    );
  });
});
