import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "../../Helpers/SeededRandom";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import { RGB } from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import { UserOverrideRecord } from "../../../Types/OnCallDutyPolicy/UserOverrideUtil";
import { getContrastRatio, parseColor } from "../../../Utils/ColorContrast";
import {
  COLOR_BLIND_DISTINCT_COLOR_DIFFERENCE,
  ColorVision,
  DISTINCT_COLOR_DIFFERENCE,
  RED_GREEN_COLOR_VISIONS,
  getColorDifference,
} from "../../../Utils/ColorVision";
import { pickColorForName } from "../../../Utils/DistinctColor";
import {
  DARK_MARK_COLOR,
  LIGHT_MARK_COLOR,
} from "../../../UI/Components/ColorPicker/ColorValue";
import PersonColors, {
  ON_CALL_PERSON_COLORS,
  PersonColor,
  PersonColorRequest,
  PersonToColor,
  UserAvatarStyle,
  getColorPreferences,
  getOverridePeople,
  getSchedulePeople,
  getUserInitials,
  normalizeUserId,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerUserColors";

/*
 * A person's colour on the on-call screens (LayerUserColors, issue #13789).
 *
 * A person's colour used to be a hash of their user id into ten colours,
 * worked out for each person alone: on a rotation of five, seven schedules in
 * ten had two people in one colour, and a customer's had four of five in the
 * same green. A page now colours its people together, from eight colours any
 * two of which can be told apart. What is pinned:
 *
 *   - the eight colours: each shows on the light and the dark card, carries
 *     its text at 4.5:1, and is far enough from every other one for readers
 *     with full colour vision and with red-green colour blindness;
 *   - each person's own colour, from their user id: the same every time, and
 *     people spread evenly over the eight;
 *   - a page's colouring: nobody shares a colour while one is free; whoever
 *     joined first keeps their own; a person joining, or a new turn order,
 *     repaints nobody; a person leaving only gives colours back; past eight,
 *     people who hand over to each other are never one colour;
 *   - the avatar's pair of colours, and the initials.
 */

const THEME_CSS: string = fs.readFileSync(
  path.resolve(__dirname, "../../../UI/Styles/Theme.css"),
  "utf8",
);

const SURFACE_TOKEN: RegExp = /--ou-surface-primary:\s*([^;]+);/;

// The surface a card sits on, in one theme's block of Theme.css.
function surfaceIn(block: string): RGB {
  const start: number = THEME_CSS.indexOf(block);

  expect(start).toBeGreaterThanOrEqual(0);

  const match: RegExpExecArray | null = SURFACE_TOKEN.exec(
    THEME_CSS.slice(start),
  );

  expect(match).not.toBeNull();

  const rgb: RGB | null = parseColor(match![1]!.trim());

  expect(rgb).not.toBeNull();

  return rgb!;
}

const LIGHT_SURFACE: RGB = surfaceIn(":root {");
const DARK_SURFACE: RGB = surfaceIn("html.dark {");

// WCAG 2.1's minimum for a coloured dot, avatar or bar (1.4.11).
const NON_TEXT_CONTRAST: number = 3;

/*
 * How far a colour must be from every grey to read as a colour: an OKLCH
 * chroma of 0.10 (10, in OKLab x100), the least a colour that names a
 * series or a person may have. The old palette's black and grey had none.
 */
const COLORFUL: number = 10;

// WCAG 2.1's minimum for text (1.4.3): a name in a block, an avatar's initials.
const TEXT_CONTRAST: number = 4.5;

const HEX_COLOR: RegExp = /^#[0-9a-f]{6}$/;

const COLORS: Array<string> = ON_CALL_PERSON_COLORS.map(
  (entry: PersonColor): string => {
    return entry.color;
  },
);

function toRgb(color: string): RGB {
  const rgb: RGB | null = parseColor(color);

  expect(rgb).not.toBeNull();

  return rgb!;
}

/*
 * User ids shaped the way the database writes them (lowercase uuid v4), from
 * a fixed seed, so every run checks the same people.
 */
function makeUserIds(count: number, seed: number = 20261211): Array<string> {
  const random: SeededRandom = seededRandom(seed);

  const hexDigits: (length: number) => string = (length: number): string => {
    let text: string = "";

    for (let index: number = 0; index < length; index++) {
      text += random(16).toString(16);
    }

    return text;
  };

  const ids: Array<string> = [];

  for (let index: number = 0; index < count; index++) {
    const variant: string = "89ab"[random(4)]!;

    ids.push(
      `${hexDigits(8)}-${hexDigits(4)}-4${hexDigits(3)}-${variant}${hexDigits(3)}-${hexDigits(12)}`,
    );
  }

  return ids;
}

const USER_IDS: Array<string> = makeUserIds(2000);

// `count` different people, drawn from the stream.
function drawPeople(random: SeededRandom, count: number): Array<string> {
  return shuffled(USER_IDS, random).slice(0, count);
}

// The day someone joined, `days` after the first of January 2024.
function joinedOn(days: number): Date {
  return new Date(Date.UTC(2024, 0, 1) + days * 24 * 60 * 60 * 1000);
}

// People with join dates in the order given: the first joined first.
function inJoinOrder(userIds: ReadonlyArray<string>): Array<PersonToColor> {
  return userIds.map((userId: string, index: number): PersonToColor => {
    return { userId, since: joinedOn(index) };
  });
}

// Each person hands over to the next, and the last to the first.
function rotation(
  userIds: ReadonlyArray<string>,
): Array<readonly [string, string]> {
  if (userIds.length < 2) {
    return [];
  }

  return userIds.map(
    (userId: string, index: number): readonly [string, string] => {
      return [userId, userIds[(index + 1) % userIds.length]!];
    },
  );
}

function colorsOf(
  colors: PersonColors,
  userIds: ReadonlyArray<string>,
): Array<string> {
  return userIds.map((userId: string): string => {
    return colors.getColor(userId);
  });
}

function ownColor(userId: string): string {
  return COLORS[getColorPreferences(userId)[0]!]!;
}

function rankOf(userId: string, color: string): number {
  return getColorPreferences(userId).indexOf(COLORS.indexOf(color));
}

// Two people whose own colour is the same one.
function findTwoWithOneOwnColor(): [string, string] {
  const firstByColor: Map<string, string> = new Map<string, string>();

  for (const userId of USER_IDS) {
    const color: string = ownColor(userId);
    const other: string | undefined = firstByColor.get(color);

    if (other) {
      return [other, userId];
    }

    firstByColor.set(color, userId);
  }

  throw new Error("No two of the test's people share an own colour.");
}

function makeLayerUser(data: {
  userId: string;
  createdAt?: Date | string | undefined;
}): OnCallDutyPolicyScheduleLayerUser {
  const layerUser: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();

  if (data.userId) {
    layerUser.userId = new ObjectID(data.userId);
  }

  if (data.createdAt !== undefined) {
    layerUser.createdAt = data.createdAt as Date;
  }

  return layerUser;
}

describe("the eight colours people are drawn in", () => {
  test("are eight different colours, written as lowercase hex", () => {
    expect(COLORS).toHaveLength(8);
    expect(new Set<string>(COLORS).size).toBe(8);

    for (const color of COLORS) {
      expect(color).toMatch(HEX_COLOR);
    }
  });

  test("are colours: none looks like black, white or a grey", () => {
    for (const color of COLORS) {
      let closestToGrey: number = Number.POSITIVE_INFINITY;

      for (let level: number = 0; level <= 255; level++) {
        closestToGrey = Math.min(
          closestToGrey,
          getColorDifference(toRgb(color), {
            red: level,
            green: level,
            blue: level,
          }),
        );
      }

      expect({ color, isColorful: closestToGrey >= COLORFUL }).toEqual({
        color,
        isColorful: true,
      });
    }
  });

  test("show on both themes: 3:1 or more against the light and the dark card", () => {
    for (const color of COLORS) {
      expect(
        getContrastRatio(toRgb(color), LIGHT_SURFACE),
      ).toBeGreaterThanOrEqual(NON_TEXT_CONTRAST);
      expect(
        getContrastRatio(toRgb(color), DARK_SURFACE),
      ).toBeGreaterThanOrEqual(NON_TEXT_CONTRAST);
    }
  });

  test("each carry text in their ink at 4.5:1 or more, the ink white or the dark text colour", () => {
    for (const entry of ON_CALL_PERSON_COLORS) {
      expect([LIGHT_MARK_COLOR, DARK_MARK_COLOR]).toContain(entry.ink);
      expect(
        getContrastRatio(toRgb(entry.color), toRgb(entry.ink)),
      ).toBeGreaterThanOrEqual(TEXT_CONTRAST);
    }
  });

  test("each wear whichever of the two inks reads better on them", () => {
    for (const entry of ON_CALL_PERSON_COLORS) {
      const other: string =
        entry.ink === LIGHT_MARK_COLOR ? DARK_MARK_COLOR : LIGHT_MARK_COLOR;

      expect(
        getContrastRatio(toRgb(entry.color), toRgb(entry.ink)),
      ).toBeGreaterThan(getContrastRatio(toRgb(entry.color), toRgb(other)));
    }
  });

  test("any two can be told apart with full colour vision: 15 or more apart", () => {
    for (let first: number = 0; first < COLORS.length; first++) {
      for (let second: number = first + 1; second < COLORS.length; second++) {
        expect(
          getColorDifference(toRgb(COLORS[first]!), toRgb(COLORS[second]!)),
        ).toBeGreaterThanOrEqual(DISTINCT_COLOR_DIFFERENCE);
      }
    }
  });

  test("any two can be told apart with protanopia or deuteranopia: 8 or more apart", () => {
    for (const vision of RED_GREEN_COLOR_VISIONS) {
      for (let first: number = 0; first < COLORS.length; first++) {
        for (let second: number = first + 1; second < COLORS.length; second++) {
          expect(
            getColorDifference(
              toRgb(COLORS[first]!),
              toRgb(COLORS[second]!),
              vision,
            ),
          ).toBeGreaterThanOrEqual(COLOR_BLIND_DISTINCT_COLOR_DIFFERENCE);
        }
      }
    }
  });

  test("measures colour blindness the way the rest of the dashboard does", () => {
    expect(RED_GREEN_COLOR_VISIONS).toEqual([
      ColorVision.Deuteranopia,
      ColorVision.Protanopia,
    ]);
  });
});

describe("a person's own colour", () => {
  test("the ids this suite checks look like the database's, and are all different", () => {
    expect(new Set<string>(USER_IDS).size).toBe(USER_IDS.length);

    for (const userId of USER_IDS.slice(0, 20)) {
      expect(userId).toMatch(
        /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
      );
    }
  });

  test("comes first in an order of all eight colours that is the person's own", () => {
    for (const userId of USER_IDS.slice(0, 200)) {
      const preferences: Array<number> = getColorPreferences(userId);

      expect([...preferences].sort()).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
    }

    const orders: Set<string> = new Set<string>(
      USER_IDS.map((userId: string): string => {
        return getColorPreferences(userId).join(",");
      }),
    );

    // 2000 people, 40,320 orders: nearly everyone has an order of their own.
    expect(orders.size).toBeGreaterThan(1900);
  });

  test("is the same for the same person, every time it is asked", () => {
    for (const userId of USER_IDS.slice(0, 200)) {
      expect(getColorPreferences(userId)).toEqual(getColorPreferences(userId));
      expect(PersonColors.NOBODY.getColor(userId)).toBe(
        PersonColors.NOBODY.getColor(userId),
      );
    }
  });

  test("is pinned for known ids, so a change to the rule is a decision, not an accident", () => {
    const pins: Array<[string, Array<number>]> = [
      ["a3f1c2d4-5b6e-4f70-8a9b-0c1d2e3f4a5b", [0, 4, 1, 3, 5, 2, 7, 6]],
      ["b7e2d3c4-6a5f-4e81-9b0c-1d2e3f4a5b6c", [1, 2, 6, 5, 7, 4, 0, 3]],
      ["c9d8e7f6-a5b4-4c3d-8e2f-1a0b9c8d7e6f", [4, 7, 6, 2, 1, 3, 0, 5]],
      ["d1e2f3a4-b5c6-4d7e-8f90-a1b2c3d4e5f6", [6, 7, 0, 4, 5, 2, 1, 3]],
    ];

    for (const [userId, preferences] of pins) {
      expect({ userId, preferences: getColorPreferences(userId) }).toEqual({
        userId,
        preferences,
      });
    }

    expect(ownColor("a3f1c2d4-5b6e-4f70-8a9b-0c1d2e3f4a5b")).toBe("#d02010");
    expect(ownColor("d1e2f3a4-b5c6-4d7e-8f90-a1b2c3d4e5f6")).toBe("#935393");
  });

  test("comes from the user id read the way the database writes it", () => {
    expect(normalizeUserId("  D1E2F3A4-B5C6-4D7E-8F90-A1B2C3D4E5F6 ")).toBe(
      "d1e2f3a4-b5c6-4d7e-8f90-a1b2c3d4e5f6",
    );
    expect(
      getColorPreferences("  D1E2F3A4-B5C6-4D7E-8F90-A1B2C3D4E5F6 "),
    ).toEqual(getColorPreferences("d1e2f3a4-b5c6-4d7e-8f90-a1b2c3d4e5f6"));
  });

  test("spreads people evenly over the eight colours", () => {
    const counts: Array<number> = COLORS.map((): number => {
      return 0;
    });

    for (const userId of USER_IDS) {
      counts[getColorPreferences(userId)[0]!]!++;
    }

    // 250 each on average; a fair die lands within 60 of that.
    for (const count of counts) {
      expect(count).toBeGreaterThan(190);
      expect(count).toBeLessThan(310);
    }
  });

  test("two people who want one colour seldom want the same one next", () => {
    const pairs: Map<string, number> = new Map<string, number>();

    for (const userId of USER_IDS) {
      const preferences: Array<number> = getColorPreferences(userId);
      const key: string = `${preferences[0]}>${preferences[1]}`;

      pairs.set(key, (pairs.get(key) || 0) + 1);
    }

    // 56 first-and-second pairs, about 36 people each.
    expect(pairs.size).toBe(56);

    pairs.forEach((count: number) => {
      expect(count).toBeGreaterThan(12);
      expect(count).toBeLessThan(65);
    });
  });
});

describe("the colours of the people on a page", () => {
  test("give everyone a colour of their own, up to eight people", () => {
    const random: SeededRandom = seededRandom(1);

    for (let trial: number = 0; trial < 800; trial++) {
      const count: number = 1 + (trial % 8);
      const people: Array<string> = drawPeople(random, count);
      const colors: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
        handOffs: rotation(people),
        groups: [people],
      });

      expect(new Set<string>(colorsOf(colors, people)).size).toBe(count);
    }
  });

  test("give each person their own colour, unless someone who joined before them wears it", () => {
    const random: SeededRandom = seededRandom(2);

    for (let trial: number = 0; trial < 500; trial++) {
      const people: Array<string> = drawPeople(random, 1 + (trial % 8));
      const colors: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
        handOffs: rotation(people),
      });

      const taken: Set<number> = new Set<number>();

      for (const userId of people) {
        const expected: number = getColorPreferences(userId).find(
          (colorIndex: number): boolean => {
            return !taken.has(colorIndex);
          },
        )!;

        expect(colors.getColor(userId)).toBe(COLORS[expected]);
        taken.add(expected);
      }

      expect(colors.getColor(people[0]!)).toBe(ownColor(people[0]!));
    }
  });

  test("go by who joined first, not by where people stand in a list", () => {
    const random: SeededRandom = seededRandom(3);

    for (let trial: number = 0; trial < 300; trial++) {
      const people: Array<string> = drawPeople(random, 2 + (trial % 14));
      const joined: Array<PersonToColor> = inJoinOrder(people);
      const request: PersonColorRequest = {
        people: joined,
        handOffs: rotation(people),
        groups: [people],
      };
      const reordered: PersonColorRequest = {
        people: shuffled(joined, random),
        handOffs: shuffled(rotation(people), random),
        groups: [shuffled(people, random)],
      };

      expect(colorsOf(PersonColors.of(reordered), people)).toEqual(
        colorsOf(PersonColors.of(request), people),
      );
    }
  });

  test("whoever joined first keeps their own colour when someone who joined later wants it", () => {
    const [first, second] = findTwoWithOneOwnColor();

    for (const [earlier, later] of [
      [first, second],
      [second, first],
    ] as Array<[string, string]>) {
      const colors: PersonColors = PersonColors.of({
        people: [
          { userId: later, since: joinedOn(5) },
          { userId: earlier, since: joinedOn(1) },
        ],
      });

      expect(colors.getColor(earlier)).toBe(ownColor(earlier));
      expect(colors.getColor(later)).not.toBe(ownColor(later));
      expect(colors.getColor(later)).toBe(
        COLORS[getColorPreferences(later)[1]!],
      );
    }
  });

  test("put someone not saved yet after everyone who is, so adding a person repaints nobody", () => {
    const [saved, added] = findTwoWithOneOwnColor();

    const colors: PersonColors = PersonColors.of({
      people: [{ userId: added }, { userId: saved, since: joinedOn(400) }],
    });

    expect(colors.getColor(saved)).toBe(ownColor(saved));
    expect(colors.getColor(added)).not.toBe(colors.getColor(saved));
  });

  test("put people with the same date, or none, in user id order", () => {
    const [first, second] = findTwoWithOneOwnColor();
    const lower: string = first < second ? first : second;
    const higher: string = first < second ? second : first;

    for (const since of [joinedOn(3), undefined]) {
      const colors: PersonColors = PersonColors.of({
        people: [
          { userId: higher, since },
          { userId: lower, since },
        ],
      });

      expect(colors.getPeople()).toEqual([lower, higher]);
      expect(colors.getColor(lower)).toBe(ownColor(lower));
    }
  });

  test("count someone on two layers from the first time they joined", () => {
    const [first, second] = findTwoWithOneOwnColor();

    // `first` joined a layer before `second` did, and another one after.
    const colors: PersonColors = PersonColors.of(
      getSchedulePeople([
        [
          makeLayerUser({ userId: second, createdAt: joinedOn(10) }),
          makeLayerUser({ userId: first, createdAt: joinedOn(20) }),
        ],
        [makeLayerUser({ userId: first, createdAt: joinedOn(5) })],
      ]),
    );

    expect(colors.getColor(first)).toBe(ownColor(first));
    expect(colors.getColor(second)).not.toBe(ownColor(second));
  });

  test("repaint nobody when a person joins", () => {
    const random: SeededRandom = seededRandom(4);

    for (let trial: number = 0; trial < 600; trial++) {
      const people: Array<string> = drawPeople(random, 1 + (trial % 8));
      const before: Array<string> = people.slice(0, -1);
      const beforeColors: PersonColors = PersonColors.of({
        people: inJoinOrder(before),
        handOffs: rotation(before),
        groups: [before],
      });
      const afterColors: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
        handOffs: rotation(people),
        groups: [people],
      });

      expect(colorsOf(afterColors, before)).toEqual(
        colorsOf(beforeColors, before),
      );
    }
  });

  test("repaint nobody when the turn order changes", () => {
    const random: SeededRandom = seededRandom(5);

    for (let trial: number = 0; trial < 300; trial++) {
      const people: Array<string> = drawPeople(random, 2 + (trial % 7));
      const rows: Array<OnCallDutyPolicyScheduleLayerUser> = people.map(
        (userId: string, index: number): OnCallDutyPolicyScheduleLayerUser => {
          return makeLayerUser({ userId, createdAt: joinedOn(index) });
        },
      );

      const before: PersonColors = PersonColors.of(getSchedulePeople([rows]));
      const after: PersonColors = PersonColors.of(
        getSchedulePeople([shuffled(rows, random)]),
      );

      expect(colorsOf(after, people)).toEqual(colorsOf(before, people));
    }
  });

  test("only ever give someone a colour they like better when a person leaves", () => {
    const random: SeededRandom = seededRandom(6);
    let repainted: number = 0;
    let stayed: number = 0;

    for (let trial: number = 0; trial < 600; trial++) {
      const people: Array<string> = drawPeople(random, 2 + (trial % 7));
      const leaving: number = random(people.length);
      const remaining: Array<string> = people.filter(
        (_userId: string, index: number): boolean => {
          return index !== leaving;
        },
      );

      const before: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
        handOffs: rotation(people),
      });
      const after: PersonColors = PersonColors.of({
        people: people
          .map((userId: string, index: number): PersonToColor => {
            return { userId, since: joinedOn(index) };
          })
          .filter((_person: PersonToColor, index: number): boolean => {
            return index !== leaving;
          }),
        handOffs: rotation(remaining),
      });

      for (const userId of remaining) {
        expect(rankOf(userId, after.getColor(userId))).toBeLessThanOrEqual(
          rankOf(userId, before.getColor(userId)),
        );

        if (after.getColor(userId) === before.getColor(userId)) {
          stayed++;
        } else {
          repainted++;
        }
      }

      expect(new Set<string>(colorsOf(after, remaining)).size).toBe(
        remaining.length,
      );
    }

    // Most people keep their colour when someone leaves.
    expect(stayed).toBeGreaterThan(repainted * 4);
  });

  test("share colours evenly once there are more people than colours", () => {
    const random: SeededRandom = seededRandom(7);

    for (let trial: number = 0; trial < 100; trial++) {
      const people: Array<string> = drawPeople(random, 9 + (trial % 40));
      const colors: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
      });
      const uses: Map<string, number> = new Map<string, number>();

      for (const color of colorsOf(colors, people)) {
        uses.set(color, (uses.get(color) || 0) + 1);
      }

      const counts: Array<number> = Array.from(uses.values());

      expect(uses.size).toBe(8);
      expect(Math.max(...counts) - Math.min(...counts)).toBeLessThanOrEqual(1);
    }
  });

  test("never give two people who hand over to each other one colour, however many people", () => {
    const random: SeededRandom = seededRandom(8);

    for (let trial: number = 0; trial < 150; trial++) {
      const people: Array<string> = drawPeople(random, 9 + (trial % 30));
      const layers: Array<Array<string>> = [[], [], []];

      people.forEach((userId: string) => {
        layers[random(layers.length)]!.push(userId);
      });

      const handOffs: Array<readonly [string, string]> = layers.flatMap(
        (layer: Array<string>): Array<readonly [string, string]> => {
          return rotation(layer);
        },
      );
      const colors: PersonColors = PersonColors.of({
        people: inJoinOrder(people),
        handOffs,
        groups: layers,
      });

      for (const [first, second] of handOffs) {
        expect(colors.getColor(first)).not.toBe(colors.getColor(second));
      }
    }
  });

  test("keep apart the people of a layer of eight or fewer, however many are on the page", () => {
    const random: SeededRandom = seededRandom(9);

    for (let trial: number = 0; trial < 150; trial++) {
      const people: Array<string> = drawPeople(random, 24);
      const layers: Array<Array<string>> = [
        people.slice(0, 8),
        people.slice(8, 13),
        people.slice(13, 21),
        people.slice(21),
      ];
      const colors: PersonColors = PersonColors.of(
        getSchedulePeople(
          layers.map(
            (
              layer: Array<string>,
            ): Array<OnCallDutyPolicyScheduleLayerUser> => {
              return layer.map(
                (userId: string): OnCallDutyPolicyScheduleLayerUser => {
                  return makeLayerUser({
                    userId,
                    createdAt: joinedOn(random(1000)),
                  });
                },
              );
            },
          ),
        ),
      );

      for (const layer of layers) {
        expect(new Set<string>(colorsOf(colors, layer)).size).toBe(
          layer.length,
        );
      }
    }
  });

  test("read an id however it is written", () => {
    const userId: string = USER_IDS[0]!;
    const colors: PersonColors = PersonColors.of({
      people: [
        { userId: ` ${userId.toUpperCase()} `, since: joinedOn(1) },
        { userId, since: joinedOn(2) },
      ],
    });

    expect(colors.getPeople()).toEqual([userId]);
    expect(colors.getColor(userId.toUpperCase())).toBe(colors.getColor(userId));
    expect(colors.isOnPage(` ${userId} `)).toBe(true);
  });

  test("leave out a person with no id", () => {
    const colors: PersonColors = PersonColors.of({
      people: [{ userId: "" }, { userId: "   " }, { userId: USER_IDS[0]! }],
    });

    expect(colors.getPeople()).toEqual([USER_IDS[0]]);
  });
});

describe("adding people to a page's colours", () => {
  test("keeps everyone the page coloured in their colour", () => {
    const random: SeededRandom = seededRandom(10);

    for (let trial: number = 0; trial < 300; trial++) {
      const people: Array<string> = drawPeople(random, 2 + (trial % 20));
      const cut: number = 1 + random(people.length - 1);
      const page: PersonColors = PersonColors.of({
        people: people.slice(0, cut).map((userId: string): PersonToColor => {
          return { userId };
        }),
      });
      const extended: PersonColors = page.extend({
        people: people.slice(cut).map((userId: string): PersonToColor => {
          return { userId, since: joinedOn(-1000) };
        }),
      });

      expect(colorsOf(extended, people.slice(0, cut))).toEqual(
        colorsOf(page, people.slice(0, cut)),
      );
    }
  });

  test("gives the people it adds colours nobody on the page wears, while there are any", () => {
    const random: SeededRandom = seededRandom(11);

    for (let trial: number = 0; trial < 300; trial++) {
      const people: Array<string> = drawPeople(random, 2 + (trial % 7));
      const cut: number = 1 + random(people.length - 1);
      const page: PersonColors = PersonColors.of({
        people: inJoinOrder(people.slice(0, cut)),
      });
      const extended: PersonColors = page.extend({
        people: inJoinOrder(people.slice(cut)),
      });

      expect(new Set<string>(colorsOf(extended, people)).size).toBe(
        people.length,
      );
    }
  });

  test("leaves the page's own colouring as it was", () => {
    const page: PersonColors = PersonColors.of({
      people: inJoinOrder(USER_IDS.slice(0, 3)),
    });
    const before: Array<string> = colorsOf(page, USER_IDS.slice(0, 6));

    page.extend({ people: inJoinOrder(USER_IDS.slice(3, 6)) });

    expect(page.getPeople()).toEqual(USER_IDS.slice(0, 3));
    expect(colorsOf(page, USER_IDS.slice(0, 6))).toEqual(before);
  });

  test("keeps a substitute apart from the person they cover", () => {
    const random: SeededRandom = seededRandom(12);

    for (let trial: number = 0; trial < 200; trial++) {
      const people: Array<string> = drawPeople(random, 12);
      const roster: Array<string> = people.slice(0, 9);
      const covered: string = roster[random(roster.length)]!;
      const substitute: string = people[9 + random(3)]!;
      const page: PersonColors = PersonColors.of({
        people: inJoinOrder(roster),
        handOffs: rotation(roster),
      }).extend(
        getOverridePeople([
          {
            overrideUserId: covered,
            routeAlertsToUserId: substitute,
            startsAt: joinedOn(1),
            endsAt: joinedOn(2),
          },
        ]),
      );

      expect(page.getColor(substitute)).not.toBe(page.getColor(covered));
    }
  });
});

describe("someone the page did not colour", () => {
  test("wears the colour they would get if they joined the page now", () => {
    const random: SeededRandom = seededRandom(13);

    for (let trial: number = 0; trial < 300; trial++) {
      const people: Array<string> = drawPeople(random, 1 + (trial % 12));
      const page: PersonColors = PersonColors.of({
        people: inJoinOrder(people.slice(0, -1)),
      });
      const newcomer: string = people[people.length - 1]!;

      expect(page.getColor(newcomer)).toBe(
        page.extend({ people: [{ userId: newcomer }] }).getColor(newcomer),
      );
    }
  });

  test("wears their own colour where nobody is coloured", () => {
    for (const userId of USER_IDS.slice(0, 200)) {
      expect(PersonColors.NOBODY.getColor(userId)).toBe(ownColor(userId));
    }
  });

  test("is not added to the page by being asked about", () => {
    const page: PersonColors = PersonColors.of({
      people: inJoinOrder(USER_IDS.slice(0, 2)),
    });

    page.getColor(USER_IDS[5]!);
    page.getAvatarStyle(USER_IDS[6]!);

    expect(page.isOnPage(USER_IDS[5]!)).toBe(false);
    expect(page.getPeople()).toEqual(USER_IDS.slice(0, 2));
  });
});

describe("a schedule's people", () => {
  test("are every row's person, with the date their row was made", () => {
    const request: PersonColorRequest = getSchedulePeople([
      [
        makeLayerUser({ userId: USER_IDS[0]!, createdAt: joinedOn(3) }),
        makeLayerUser({ userId: USER_IDS[1]! }),
      ],
      [makeLayerUser({ userId: USER_IDS[2]!, createdAt: joinedOn(1) })],
    ]);

    expect(request.people).toEqual([
      { userId: USER_IDS[0], since: joinedOn(3) },
      { userId: USER_IDS[1], since: undefined },
      { userId: USER_IDS[2], since: joinedOn(1) },
    ]);
  });

  test("read a date sent as text as well as a Date", () => {
    const request: PersonColorRequest = getSchedulePeople([
      [
        makeLayerUser({
          userId: USER_IDS[0]!,
          createdAt: "2024-03-04T05:06:07.000Z",
        }),
      ],
    ]);

    expect(request.people[0]!.since).toEqual(
      new Date("2024-03-04T05:06:07.000Z"),
    );
  });

  test("hand over in turn, the last to the first, a layer to a group", () => {
    const request: PersonColorRequest = getSchedulePeople([
      USER_IDS.slice(0, 3).map(
        (userId: string): OnCallDutyPolicyScheduleLayerUser => {
          return makeLayerUser({ userId });
        },
      ),
      [makeLayerUser({ userId: USER_IDS[3]! })],
    ]);

    expect(request.handOffs).toEqual([
      [USER_IDS[0], USER_IDS[1]],
      [USER_IDS[1], USER_IDS[2]],
      [USER_IDS[2], USER_IDS[0]],
    ]);
    expect(request.groups).toEqual([USER_IDS.slice(0, 3), [USER_IDS[3]]]);
  });

  test("leave out a row with nobody on it", () => {
    const request: PersonColorRequest = getSchedulePeople([
      [makeLayerUser({ userId: "" }), makeLayerUser({ userId: USER_IDS[0]! })],
    ]);

    expect(request.people).toEqual([{ userId: USER_IDS[0], since: undefined }]);
    expect(request.handOffs).toEqual([]);
  });
});

describe("the people overrides bring", () => {
  const override: (data: {
    away: string;
    covering?: string | undefined;
  }) => UserOverrideRecord = (data: {
    away: string;
    covering?: string | undefined;
  }): UserOverrideRecord => {
    return {
      overrideUserId: data.away,
      routeAlertsToUserId: data.covering,
      startsAt: joinedOn(1),
      endsAt: joinedOn(2),
    } as UserOverrideRecord;
  };

  test("are each substitute, beside the person they cover", () => {
    const request: PersonColorRequest = getOverridePeople([
      override({ away: USER_IDS[0]!, covering: USER_IDS[1]! }),
    ]);

    expect(request.people).toEqual([
      { userId: USER_IDS[0] },
      { userId: USER_IDS[1] },
    ]);
    expect(request.handOffs).toEqual([[USER_IDS[1], USER_IDS[0]]]);
  });

  test("are nobody new for a skip, which the rotation's next person covers", () => {
    const request: PersonColorRequest = getOverridePeople([
      override({ away: USER_IDS[0]! }),
    ]);

    expect(request.people).toEqual([{ userId: USER_IDS[0] }]);
    expect(request.handOffs).toEqual([]);
  });
});

describe("the rotation the customer reported (#13789)", () => {
  test("five people: the old rule gave two of them one colour seven times in ten, the page's colours never do", () => {
    const random: SeededRandom = seededRandom(14);
    const trials: number = 2000;
    let oldClashes: number = 0;
    let newClashes: number = 0;
    let fourOfFive: boolean = false;

    for (let trial: number = 0; trial < trials; trial++) {
      const people: Array<string> = drawPeople(random, 5);
      const oldColors: Array<string> = people.map((userId: string): string => {
        return pickColorForName(normalizeUserId(userId)).toString();
      });
      const newColors: Array<string> = colorsOf(
        PersonColors.of({
          people: inJoinOrder(people),
          handOffs: rotation(people),
          groups: [people],
        }),
        people,
      );

      if (new Set<string>(oldColors).size < 5) {
        oldClashes++;
      }

      if (new Set<string>(oldColors).size <= 2) {
        fourOfFive = true;
      }

      if (new Set<string>(newColors).size < 5) {
        newClashes++;
      }
    }

    expect(oldClashes / trials).toBeGreaterThan(0.6);
    expect(fourOfFive).toBe(true);
    expect(newClashes).toBe(0);
  });
});

describe("an initials avatar", () => {
  test("is the person's colour behind initials in that colour's ink", () => {
    const page: PersonColors = PersonColors.of({
      people: inJoinOrder(USER_IDS.slice(0, 12)),
    });

    for (const userId of USER_IDS.slice(0, 20)) {
      const style: UserAvatarStyle = page.getAvatarStyle(userId);
      const entry: PersonColor = ON_CALL_PERSON_COLORS.find(
        (candidate: PersonColor): boolean => {
          return candidate.color === page.getColor(userId);
        },
      )!;

      expect(style).toEqual({
        backgroundColor: page.getColor(userId),
        color: page.getInk(userId),
      });
      expect(page.getInk(userId)).toBe(entry.ink);
    }
  });

  test("has initials at 4.5:1 or more, whoever it is", () => {
    for (const userId of USER_IDS.slice(0, 200)) {
      const style: UserAvatarStyle = PersonColors.NOBODY.getAvatarStyle(userId);

      expect(
        getContrastRatio(toRgb(style.backgroundColor), toRgb(style.color)),
      ).toBeGreaterThanOrEqual(TEXT_CONTRAST);
    }
  });

  test("names both colours as colours, not theme classes, so the dark theme cannot fade the initials", () => {
    const style: UserAvatarStyle = PersonColors.NOBODY.getAvatarStyle(
      USER_IDS[0]!,
    );

    expect(style.backgroundColor).toMatch(HEX_COLOR);
    expect(style.color).toMatch(HEX_COLOR);
  });

  test("hands out a fresh object, so one card cannot recolour another", () => {
    const first: UserAvatarStyle = PersonColors.NOBODY.getAvatarStyle(
      USER_IDS[0]!,
    );
    first.backgroundColor = "#000000";

    expect(PersonColors.NOBODY.getAvatarStyle(USER_IDS[0]!)).not.toBe(first);
    expect(
      PersonColors.NOBODY.getAvatarStyle(USER_IDS[0]!).backgroundColor,
    ).toBe(ownColor(USER_IDS[0]!));
  });
});

describe("initials", () => {
  test("are the first letters of the first two names", () => {
    expect(getUserInitials("Alice Scheduled", "alice@example.com")).toBe("AS");
    expect(getUserInitials("ada lovelace byron", "")).toBe("AL");
  });

  test("are the first two letters of a single name", () => {
    expect(getUserInitials("Bob", "bob@example.com")).toBe("BO");
  });

  test("come from the email when there is no name", () => {
    expect(getUserInitials("", "carol@example.com")).toBe("CA");
  });

  test("are a question mark for nobody at all", () => {
    expect(getUserInitials("", "")).toBe("?");
  });

  test("ignore extra spaces", () => {
    expect(getUserInitials("  Dee   Dee  ", "")).toBe("DD");
  });
});
