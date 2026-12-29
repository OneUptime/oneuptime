import { describe, expect, test } from "@jest/globals";
import Color from "../../../Types/Color";
import {
  DashboardValueMapping,
  DashboardValueMappingMatch,
  DashboardValueMappings,
} from "../../../Types/Dashboard/DashboardValueMapping";
import {
  MappableValue,
  changeValueMappingMatch,
  doValueMappingsOverlap,
  findValueMapping,
  getNextValueMapping,
  isValueMappingMatchSet,
  readValueMapping,
  readValueMappings,
} from "../../../Utils/Dashboard/ValueMappings";

/*
 * A value said in words and a color (issues #22006, #16498), the rules
 * alone: what a stored mapping is read as, which one is in force for a
 * value, and when it is their order that decides. The settings' list is
 * tested in Tests/App/Dashboard/ValueMappingsEditor.test.tsx, the widgets in
 * Tests/App/Dashboard/MappedValuesInWidgets.test.tsx.
 */

const VALUE: DashboardValueMappingMatch = DashboardValueMappingMatch.Value;
const RANGE: DashboardValueMappingMatch = DashboardValueMappingMatch.Range;
const NO_DATA: DashboardValueMappingMatch = DashboardValueMappingMatch.NoData;

/*
 * The firewall interface of issue #16498: utilisation in green up to 80,
 * yellow up to 95, orange up to 100, 101 for an interface that is down, and
 * nothing at all when its device does not answer.
 */
const INTERFACE: DashboardValueMappings = {
  mappings: [
    { match: RANGE, from: 0, to: 79.99, color: "#22c55e" },
    { match: RANGE, from: 80, to: 94.99, color: "#eab308" },
    { match: RANGE, from: 95, to: 100, color: "#f97316" },
    { match: VALUE, value: "101", text: "DOWN", color: "#ef4444" },
    { match: NO_DATA, text: "UNKNOWN", color: "#6b7280" },
  ],
};

function find(
  value: MappableValue,
  mappings: DashboardValueMappings | null | undefined,
  decimals?: number,
): DashboardValueMapping | null {
  return findValueMapping({ value, mappings, decimals });
}

describe("reading a stored mapping", () => {
  test("a whole one is read as it is", () => {
    expect(
      readValueMapping({
        match: "Value",
        value: "101",
        text: "DOWN",
        color: "#ef4444",
      }),
    ).toEqual({ match: VALUE, value: "101", text: "DOWN", color: "#ef4444" });
    expect(
      readValueMapping({ match: "Range", from: 0, to: 80, color: "#22c55e" }),
    ).toEqual({ match: RANGE, from: 0, to: 80, color: "#22c55e" });
    expect(readValueMapping({ match: "NoData", text: "Unknown" })).toEqual({
      match: NO_DATA,
      text: "Unknown",
    });
  });

  test("numbers and words written by hand are read for what they say", () => {
    expect(
      readValueMapping({ match: "Value", value: 101, text: "  DOWN  " }),
    ).toEqual({ match: VALUE, value: "101", text: "DOWN" });
    expect(
      readValueMapping({ match: "Value", value: true, text: "Up" }),
    ).toEqual({ match: VALUE, value: "true", text: "Up" });
    expect(
      readValueMapping({ match: "Range", from: " 95 ", to: "", text: "Full" }),
    ).toEqual({ match: RANGE, from: 95, to: undefined, text: "Full" });
  });

  test("a range typed the other way round is the same range", () => {
    expect(
      readValueMapping({ match: "Range", from: 100, to: 80, text: "High" }),
    ).toEqual({ match: RANGE, from: 80, to: 100, text: "High" });
  });

  test("a color is kept as a code, however it was written", () => {
    const colorOf: (color: unknown) => string | undefined = (
      color: unknown,
    ): string | undefined => {
      return readValueMapping({ match: "NoData", text: "Unknown", color })
        ?.color;
    };

    expect(colorOf("#EF4444")).toBe("#ef4444");
    expect(colorOf("ef4444")).toBe("#ef4444");
    expect(colorOf("#f00")).toBe("#ff0000");
    expect(colorOf("rgb(239, 68, 68)")).toBe("#ef4444");
    expect(colorOf(new Color("#ef4444"))).toBe("#ef4444");
  });

  test("anything that is not a color is no color, and reaches no style", () => {
    for (const color of [
      "red; background: url(https://example.com)",
      "tomato",
      "#12",
      "",
      "   ",
      42,
      {},
      null,
    ]) {
      expect(
        readValueMapping({ match: "NoData", text: "Unknown", color }),
      ).toEqual({ match: NO_DATA, text: "Unknown" });
    }
  });

  test("one that matches nothing, or says nothing, is not in force", () => {
    for (const stored of [
      null,
      undefined,
      "DOWN",
      [],
      {},
      { match: "Value", text: "DOWN" },
      { match: "Value", value: "  ", text: "DOWN" },
      { match: "Range", text: "DOWN" },
      { match: "Range", from: "many", to: null, text: "DOWN" },
      { match: "Range", from: 1, to: 2 },
      { match: "Range", from: 1, to: 2, text: "  ", color: "nothing" },
      { match: "NoData" },
      { match: "Regex", value: ".*", text: "DOWN" },
      { value: "101", text: "DOWN" },
    ]) {
      expect(readValueMapping(stored)).toBeNull();
    }
  });
});

describe("reading a widget's stored mappings", () => {
  test("those in force, in their order, and whether the value stays beside them", () => {
    expect(
      readValueMappings({
        mappings: [
          { match: "Value", value: "1", text: "Up" },
          { match: "Value", text: "half typed" },
          { match: "Value", value: "0", text: "Down" },
        ],
        isValueShown: true,
      }),
    ).toEqual({
      mappings: [
        { match: VALUE, value: "1", text: "Up" },
        { match: VALUE, value: "0", text: "Down" },
      ],
      isValueShown: true,
    });
  });

  test("the value is beside them only when it says so", () => {
    for (const isValueShown of [undefined, false, "true", 1]) {
      expect(
        readValueMappings({
          mappings: [{ match: "NoData", text: "Unknown" }],
          isValueShown,
        })?.isValueShown,
      ).toBe(false);
    }
  });

  test("none in force is none at all", () => {
    for (const stored of [
      undefined,
      null,
      "",
      "mappings",
      [],
      {},
      { mappings: null },
      { mappings: "1 = Up" },
      { mappings: [] },
      { mappings: [{ match: "Value" }, null, 4], isValueShown: true },
    ]) {
      expect(readValueMappings(stored)).toBeNull();
    }
  });
});

describe("which mapping is in force", () => {
  test("the firewall interface reads as its owner wrote it", () => {
    expect(find(0, INTERFACE)?.color).toBe("#22c55e");
    expect(find(12.4, INTERFACE)?.color).toBe("#22c55e");
    expect(find(80, INTERFACE)?.color).toBe("#eab308");
    expect(find(94, INTERFACE)?.color).toBe("#eab308");
    expect(find(100, INTERFACE)?.color).toBe("#f97316");
    expect(find(101, INTERFACE)?.text).toBe("DOWN");
    expect(find(null, INTERFACE)?.text).toBe("UNKNOWN");
    expect(find(102, INTERFACE)).toBeNull();
    expect(find(-1, INTERFACE)).toBeNull();
  });

  test("the number on screen is the one compared", () => {
    // 79.996 is drawn as 80.00%, and 79.994 as 79.99%.
    expect(find(79.996, INTERFACE, 2)?.color).toBe("#eab308");
    expect(find(79.994, INTERFACE, 2)?.color).toBe("#22c55e");
    // Unrounded, both fall between two ranges.
    expect(find(79.996, INTERFACE)).toBeNull();
    // 100.6 is drawn as 101.
    expect(find(100.6, INTERFACE, 0)?.text).toBe("DOWN");
    // 0.1 + 0.2 is 0.3 to a reader.
    expect(
      find(
        0.1 + 0.2,
        { mappings: [{ match: VALUE, value: "0.3", text: "Third" }] },
        2,
      )?.text,
    ).toBe("Third");
  });

  test("both ends of a range belong to it, and a missing end is open", () => {
    const mappings: DashboardValueMappings = {
      mappings: [
        { match: RANGE, to: 0, text: "Below" },
        { match: RANGE, from: 10, to: 20, text: "Between" },
        { match: RANGE, from: 95, text: "Above" },
      ],
    };

    expect(find(-400, mappings)?.text).toBe("Below");
    expect(find(0, mappings)?.text).toBe("Below");
    expect(find(5, mappings)).toBeNull();
    expect(find(10, mappings)?.text).toBe("Between");
    expect(find(20, mappings)?.text).toBe("Between");
    expect(find(95, mappings)?.text).toBe("Above");
    expect(find(1e12, mappings)?.text).toBe("Above");
  });

  test("ranges that share an end leave no gap, and the first in the list has it", () => {
    const ranges: Array<DashboardValueMapping> = [
      { match: RANGE, from: 0, to: 80, text: "Fine" },
      { match: RANGE, from: 80, to: 95, text: "Busy" },
      { match: RANGE, from: 95, to: 100, text: "Full" },
    ];

    expect(find(80, { mappings: ranges })?.text).toBe("Fine");
    expect(find(80.001, { mappings: ranges })?.text).toBe("Busy");
    expect(find(95, { mappings: ranges })?.text).toBe("Busy");
    expect(find(95.001, { mappings: ranges })?.text).toBe("Full");

    const fromTheTop: Array<DashboardValueMapping> = [...ranges].reverse();

    expect(find(80, { mappings: fromTheTop })?.text).toBe("Busy");
    expect(find(95, { mappings: fromTheTop })?.text).toBe("Full");
    expect(find(79.999, { mappings: fromTheTop })?.text).toBe("Fine");
  });

  test("of two that fit the same value the first in the list wins, whatever they are", () => {
    const anything: DashboardValueMapping = {
      match: RANGE,
      text: "Anything",
      from: 0,
    };
    const errors: DashboardValueMapping = {
      match: RANGE,
      text: "Errors",
      from: 500,
      to: 599,
    };
    const unavailable: DashboardValueMapping = {
      match: VALUE,
      text: "Unavailable",
      value: "503",
    };

    // One value does not come before a range by itself, nor a short range.
    for (const mappings of [
      [anything, errors, unavailable],
      [errors, unavailable, anything],
      [unavailable, anything, errors],
    ]) {
      expect(find(503, { mappings })).toBe(mappings[0]);
    }

    const exactFirst: Array<DashboardValueMapping> = [
      unavailable,
      errors,
      anything,
    ];

    expect(find(503, { mappings: exactFirst })?.text).toBe("Unavailable");
    expect(find(500, { mappings: exactFirst })?.text).toBe("Errors");
    expect(find(200, { mappings: exactFirst })?.text).toBe("Anything");
    // The word of a status code's label, too.
    expect(find("503", { mappings: exactFirst })?.text).toBe("Unavailable");
    expect(find("503", { mappings: [errors, unavailable] })?.text).toBe(
      "Errors",
    );
  });

  test("the first of two for no data, or for the same word, is the one shown", () => {
    const mappings: DashboardValueMappings = {
      mappings: [
        { match: VALUE, value: "up", text: "Running" },
        { match: NO_DATA, text: "Unknown" },
        { match: VALUE, value: "UP", text: "Alive" },
        { match: NO_DATA, text: "Silent" },
      ],
    };

    expect(find("Up", mappings)?.text).toBe("Running");
    expect(find(null, mappings)?.text).toBe("Unknown");
  });

  test("a word is matched whole, whatever its case, and one that is a number by it too", () => {
    const mappings: DashboardValueMappings = {
      mappings: [
        { match: VALUE, value: "up", text: "Running" },
        { match: VALUE, value: "true", text: "Yes" },
        { match: RANGE, from: 500, to: 599, text: "Server error" },
      ],
    };

    expect(find("UP", mappings)?.text).toBe("Running");
    expect(find(" up ", mappings)?.text).toBe("Running");
    expect(find("upstream", mappings)).toBeNull();
    expect(find(true, mappings)?.text).toBe("Yes");
    expect(find(false, mappings)).toBeNull();
    // A status code's label: text to the source, a number to a reader.
    expect(find("503", mappings)?.text).toBe("Server error");
    expect(find("5xx", mappings)).toBeNull();
  });

  test("a value written differently is the same number", () => {
    expect(
      find(1, { mappings: [{ match: VALUE, value: "1.0", text: "Up" }] })?.text,
    ).toBe("Up");
    expect(
      find(1000, { mappings: [{ match: VALUE, value: "1e3", text: "Max" }] })
        ?.text,
    ).toBe("Max");
  });

  test("no data is no value at all: not zero, not a word", () => {
    const mappings: DashboardValueMappings = {
      mappings: [{ match: NO_DATA, text: "Unknown" }],
    };

    for (const nothing of [null, undefined, NaN, Infinity, "", "   "]) {
      expect(find(nothing, mappings)?.text).toBe("Unknown");
    }

    for (const something of [0, -0, "0", false, "null"]) {
      expect(find(something, mappings)).toBeNull();
    }
  });

  test("a value or a range never says something about no data", () => {
    const mappings: DashboardValueMappings = {
      mappings: [
        { match: RANGE, from: -1000, text: "Any number" },
        { match: VALUE, value: "null", text: "The word" },
      ],
    };

    expect(find(null, mappings)).toBeNull();
    expect(find("null", mappings)?.text).toBe("The word");
  });

  test("without mappings there is none in force", () => {
    expect(find(1, null)).toBeNull();
    expect(find(null, undefined)).toBeNull();
    expect(find(1, { mappings: [] })).toBeNull();
  });
});

describe("whether their order decides", () => {
  const SHOWN: Pick<DashboardValueMapping, "text"> = { text: "Shown" };

  test("a list no value fits twice says nothing of its order", () => {
    expect(doValueMappingsOverlap([])).toBe(false);
    expect(doValueMappingsOverlap(INTERFACE.mappings)).toBe(false);
    expect(
      doValueMappingsOverlap([
        { match: VALUE, value: "1", ...SHOWN },
        { match: VALUE, value: "0", ...SHOWN },
        { match: NO_DATA, ...SHOWN },
      ]),
    ).toBe(false);
  });

  test("ranges that share an end, one in another, and a value in a range do", () => {
    expect(
      doValueMappingsOverlap([
        { match: RANGE, from: 0, to: 80, ...SHOWN },
        { match: RANGE, from: 80, to: 95, ...SHOWN },
      ]),
    ).toBe(true);
    expect(
      doValueMappingsOverlap([
        { match: RANGE, from: 0, ...SHOWN },
        { match: VALUE, value: "101", ...SHOWN },
      ]),
    ).toBe(true);
    // In whatever order, and whatever lies between them.
    expect(
      doValueMappingsOverlap([
        { match: VALUE, value: "101", ...SHOWN },
        { match: NO_DATA, ...SHOWN },
        { match: RANGE, from: 0, ...SHOWN },
      ]),
    ).toBe(true);
  });

  test("a mapping half typed is not in force, and overlaps none", () => {
    expect(
      doValueMappingsOverlap([
        { match: RANGE, from: 0, to: 80, ...SHOWN },
        { match: RANGE, from: 80 },
      ]),
    ).toBe(false);
    expect(doValueMappingsOverlap([{ match: VALUE }, { match: VALUE }])).toBe(
      false,
    );
  });

  /*
   * Every pair of these mappings, held to what it means: that there is a
   * value which each of the two, on its own, is in force for.
   */
  test("it is so for a pair exactly when some value fits both", () => {
    const some: Array<DashboardValueMapping> = [
      { match: RANGE, to: 2, ...SHOWN },
      { match: RANGE, from: 2, to: 4, ...SHOWN },
      { match: RANGE, from: 3, to: 3, ...SHOWN },
      { match: RANGE, from: 4.5, to: 6, ...SHOWN },
      { match: RANGE, from: 6.5, ...SHOWN },
      { match: VALUE, value: "2", ...SHOWN },
      { match: VALUE, value: "2.0", ...SHOWN },
      { match: VALUE, value: "4.25", ...SHOWN },
      { match: VALUE, value: "Up", ...SHOWN },
      { match: VALUE, value: "up", ...SHOWN },
      { match: NO_DATA, ...SHOWN },
    ];
    const values: Array<MappableValue> = [null, "up", "down"];

    for (let quarter: number = -4; quarter <= 40; quarter++) {
      values.push(quarter / 4);
    }

    let overlapping: number = 0;

    for (const [index, one] of some.entries()) {
      for (const other of some.slice(index)) {
        const isShared: boolean = values.some(
          (value: MappableValue): boolean => {
            return (
              find(value, { mappings: [one] }) !== null &&
              find(value, { mappings: [other] }) !== null
            );
          },
        );

        overlapping += isShared ? 1 : 0;
        expect([one, other, doValueMappingsOverlap([one, other])]).toEqual([
          one,
          other,
          isShared,
        ]);
        expect([one, other, doValueMappingsOverlap([other, one])]).toEqual([
          one,
          other,
          isShared,
        ]);
      }
    }

    expect(overlapping).toBeGreaterThan(some.length);
  });
});

describe("writing a mapping in the settings", () => {
  test("it is about something once it names it", () => {
    for (const whole of [
      { match: VALUE, value: "101" },
      { match: VALUE, value: "0" },
      { match: RANGE, from: 0 },
      { match: RANGE, to: 80 },
      { match: NO_DATA },
    ] as Array<DashboardValueMapping>) {
      expect(isValueMappingMatchSet(whole)).toBe(true);
    }

    for (const half of [
      { match: VALUE },
      { match: VALUE, value: " " },
      { match: RANGE },
    ] as Array<DashboardValueMapping>) {
      expect(isValueMappingMatchSet(half)).toBe(false);
    }
  });

  test("made about something else, it keeps its words, its color and its number", () => {
    const down: DashboardValueMapping = {
      match: VALUE,
      value: "95",
      text: "High",
      color: "#f97316",
    };
    const range: DashboardValueMapping = changeValueMappingMatch(down, RANGE);

    expect(range).toEqual({
      match: RANGE,
      from: 95,
      text: "High",
      color: "#f97316",
    });
    expect(changeValueMappingMatch(range, VALUE)).toEqual(down);
    expect(changeValueMappingMatch(range, NO_DATA)).toEqual({
      match: NO_DATA,
      text: "High",
      color: "#f97316",
    });
  });

  test("a word is not a number to start a range from, and the same kind is no change", () => {
    const word: DashboardValueMapping = { match: VALUE, value: "failed" };

    expect(changeValueMappingMatch(word, RANGE)).toEqual({ match: RANGE });
    expect(changeValueMappingMatch(word, VALUE)).toBe(word);
    // A range open at its start gives the number it has.
    expect(changeValueMappingMatch({ match: RANGE, to: 80 }, VALUE)).toEqual({
      match: VALUE,
      value: "80",
    });
  });

  test("the next one goes on from a range, and is a value else", () => {
    expect(getNextValueMapping([])).toEqual({ match: VALUE });
    expect(getNextValueMapping([{ match: RANGE, from: 0, to: 80 }])).toEqual({
      match: RANGE,
      from: 80,
    });
    expect(getNextValueMapping([{ match: RANGE, from: 95 }])).toEqual({
      match: RANGE,
    });
    expect(
      getNextValueMapping([
        { match: RANGE, from: 0, to: 80 },
        { match: VALUE, value: "101" },
      ]),
    ).toEqual({ match: VALUE });
  });

  test("a mapping just added is not in force", () => {
    for (const mappings of [
      [],
      [{ match: RANGE, from: 0, to: 80, color: "#22c55e" }],
    ] as Array<Array<DashboardValueMapping>>) {
      expect(readValueMapping(getNextValueMapping(mappings))).toBeNull();
    }
  });
});
