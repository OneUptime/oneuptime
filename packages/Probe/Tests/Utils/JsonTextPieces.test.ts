import JsonTextPieces, {
  JSON_TEXT_PIECE_VALUES,
} from "../../Utils/JsonTextPieces";
import { describe, expect, test } from "@jest/globals";

/*
 * A VALUE'S JSON TEXT, A PIECE AT A TIME (#12303).
 *
 * The pieces, joined, are JSON.stringify's text to the character, whatever
 * the value holds; and no piece is the text of more than
 * JSON_TEXT_PIECE_VALUES values, so writing one never holds the probe's
 * event loop up for long, however large the value.
 */

function joined(value: unknown, mostValuesInAPiece?: number): string {
  return Array.from(JsonTextPieces.of(value, mostValuesInAPiece)).join("");
}

// Values that hold everything JSON.stringify has a rule for.
const VALUES: Array<{ name: string; value: unknown }> = [
  { name: "an empty object", value: {} },
  { name: "an empty array", value: [] },
  {
    name: "every kind of primitive",
    value: {
      text: "plain",
      quoted: 'a "quote", a back\\slash, a\nline and a\ttab',
      unicode: "naïve café – 日本語 – \u{1F600}",
      control: "\u0000\u001f\u007f",
      loneSurrogate: "\ud800",
      zero: 0,
      negativeZero: -0,
      integer: 42,
      fraction: -3.25,
      large: 1e21,
      small: 5e-324,
      notANumber: Number.NaN,
      infinite: Number.POSITIVE_INFINITY,
      yes: true,
      no: false,
      nothing: null,
    },
  },
  {
    name: "members JSON.stringify leaves out, and elements it writes as null",
    value: {
      kept: 1,
      missing: undefined,
      method: (): number => {
        return 1;
      },
      symbol: Symbol("s"),
      list: [
        undefined,
        (): number => {
          return 1;
        },
        Symbol("t"),
        2,
      ],
      // eslint-disable-next-line no-sparse-arrays
      sparse: [1, , 3],
    },
  },
  {
    name: "objects that write themselves, and boxed primitives",
    value: {
      at: new Date(Date.UTC(2026, 11, 3, 14, 30, 0)),
      buffer: Buffer.from("bytes"),
      custom: {
        toJSON: (): unknown => {
          return { written: ["by", "toJSON"] };
        },
      },
      boxedText: new String("boxed"),
      boxedNumber: new Number(7),
      boxedFlag: new Boolean(false),
      list: [new Date(0), new String("x")],
    },
  },
  {
    name: "objects that write themselves as nothing: left out, or null in an array",
    value: {
      first: {
        toJSON: (): undefined => {
          return undefined;
        },
      },
      kept: 1,
      also: {
        toJSON: (): undefined => {
          return undefined;
        },
      },
      list: [
        {
          toJSON: (): undefined => {
            return undefined;
          },
        },
        2,
      ],
    },
  },
  {
    name: "member names that need escaping, and names that are numbers",
    value: {
      'a "quoted" name': 1,
      "a\nline": 2,
      "10": "ten",
      "2": "two",
      "": "empty",
    },
  },
  {
    name: "nesting, deep and wide",
    value: {
      level1: {
        level2: { level3: { level4: [[[[{ deepest: true }]]]] } },
      },
      wide: Array.from({ length: 50 }, (_unused: unknown, index: number) => {
        return { index, tags: [`t${index}`, { even: index % 2 === 0 }] };
      }),
    },
  },
  {
    name: "a collection's shape: resources of scopes of metrics of points",
    value: {
      probeKey: "key",
      probeId: "11111111-2222-4333-8444-555555555555",
      resourceMetrics: Array.from(
        { length: 3 },
        (_unused: unknown, resource: number) => {
          return {
            resource: {
              attributes: [
                { key: "vm.name", value: { stringValue: `vm-${resource}` } },
              ],
            },
            scopeMetrics: [
              {
                metrics: Array.from(
                  { length: 4 },
                  (_metric: unknown, metric: number) => {
                    return {
                      name: `metric.${metric}`,
                      gauge: {
                        dataPoints: Array.from(
                          { length: 25 },
                          (_point: unknown, point: number) => {
                            return {
                              timeUnixNano: String(1_800_000_000 + point),
                              asDouble: point / 3,
                              attributes: [],
                            };
                          },
                        ),
                      },
                    };
                  },
                ),
              },
            ],
          };
        },
      ),
    },
  },
];

describe("JsonTextPieces", () => {
  for (const { name, value } of VALUES) {
    test(`${name}: joined, the pieces are JSON.stringify's text, split up or not`, () => {
      const expected: string = JSON.stringify(value);

      // As a probe writes them, and split up as far as they go.
      expect(joined(value)).toBe(expected);
      expect(joined(value, 1)).toBe(expected);
      expect(joined(value, 3)).toBe(expected);
    });
  }

  test("a value of no more than the most values a piece holds is one piece: JSON.stringify's own text", () => {
    const value: unknown = VALUES.find(
      (entry: { name: string; value: unknown }): boolean => {
        return entry.name === "nesting, deep and wide";
      },
    )!.value;

    expect(Array.from(JsonTextPieces.of(value))).toEqual([
      JSON.stringify(value),
    ]);
  });

  test("a value of more is split up, each piece the text of no more than the most a piece holds", () => {
    const points: Array<{ at: number; value: number; labels: Array<string> }> =
      Array.from(
        { length: JSON_TEXT_PIECE_VALUES * 3 },
        (_unused: unknown, index: number) => {
          return { at: index, value: index * 2, labels: ["a", "b"] };
        },
      );
    const value: { points: typeof points } = { points };
    const pieces: Array<string> = Array.from(JsonTextPieces.of(value));

    expect(pieces.join("")).toBe(JSON.stringify(value));

    /*
     * The points hold more than a piece may: each point, of 6 values, is a
     * piece of its own, after the comma before it.
     */
    const longestPoint: number = JSON.stringify(
      points[points.length - 1],
    ).length;

    expect(pieces.length).toBeGreaterThan(points.length);
    expect(
      pieces.reduce((longest: number, piece: string): number => {
        return Math.max(longest, piece.length);
      }, 0),
    ).toBe(",".length + longestPoint);
  });

  test("a circular value throws, as JSON.stringify does, split up or not", () => {
    const small: Record<string, unknown> = { name: "loop" };
    small["self"] = small;

    const large: Record<string, unknown> = {
      points: Array.from({ length: JSON_TEXT_PIECE_VALUES * 2 }, () => {
        return 1;
      }),
    };
    large["self"] = large;

    for (const value of [small, large]) {
      expect(() => {
        return JSON.stringify(value);
      }).toThrow(TypeError);
      expect(() => {
        return joined(value);
      }).toThrow(TypeError);
    }
  });

  test("the same value twice, side by side, is no circle", () => {
    const shared: Array<number> = [1, 2, 3];
    const value: unknown = { first: shared, second: shared, list: [shared] };

    expect(joined(value, 1)).toBe(JSON.stringify(value));
  });

  test("a value JSON.stringify writes no text for is refused", () => {
    for (const value of [
      undefined,
      (): void => {
        return;
      },
      Symbol("s"),
    ]) {
      expect(() => {
        return JsonTextPieces.of(value);
      }).toThrow(TypeError);
    }
  });
});
