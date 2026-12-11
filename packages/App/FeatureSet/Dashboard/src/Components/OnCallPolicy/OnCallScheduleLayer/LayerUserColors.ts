import { getLayerUserUserId } from "./LayersDraft";
import {
  DARK_MARK_COLOR,
  LIGHT_MARK_COLOR,
} from "Common/UI/Components/ColorPicker/ColorValue";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import { UserOverrideRecord } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";

/*
 * A person's colour on the on-call screens.
 *
 * The calendars on a schedule's pages and the Schedule Timeline draw each
 * person's shifts in their colour, beside the avatar and the legend dot that
 * name them, so a reader can follow one person down the week without reading
 * every block. That only works when the people on a page look different. A
 * person's colour used to be a hash of their user id into ten colours, worked
 * out for each person alone: on a rotation of five, seven schedules in ten had
 * two people in one colour, and a customer's had four of five in the same
 * green (#13789). Some of the ten were near twins too (a green and a lime, a
 * purple and a fuchsia), and to a colour-blind reader indigo, purple and
 * fuchsia were one colour.
 *
 * So a page now colours its people together (PersonColors):
 *
 *   - from eight colours, every two of which can be told apart (below);
 *   - nobody shares a colour with anyone else on the page, up to eight
 *     people. Past eight, colours repeat, but never for two people who hand
 *     over to each other, and while it can be helped never for two people on
 *     one schedule;
 *   - each person still has a colour of their own, picked from their user id,
 *     and wears it wherever it is free: a person takes their next choice only
 *     when someone who came to the page before them already wears it;
 *   - who came first is who joined the schedule first (when their row in its
 *     layers was created), so adding a person never repaints anyone, a new
 *     turn order never repaints anyone, and taking a person out can only give
 *     someone back a colour they would rather have. The Schedule Timeline,
 *     which cannot know when anyone joined, goes by user id, over every
 *     schedule it loaded, so a filter never repaints the people it leaves;
 *   - nothing is stored: the same people get the same colours on every visit.
 *
 * Everything on a page asks the same PersonColors (PersonColorScope), so a
 * person is one colour in their avatar, in every calendar and in the legend.
 * Most people are the same colour from page to page too: their own.
 */

export interface PersonColor {
  // Behind the person: an avatar, a calendar block, a bar's edge, a legend dot.
  color: string;
  // The text drawn on that colour (initials, a name in a calendar block).
  ink: string;
}

/*
 * Eight colours, in hue order: red, gold, green, sky, blue, violet, plum and
 * pink. Computed, not picked by eye. Each of them:
 *
 *   - shows on both themes: 3:1 or more against the light card (white) and
 *     the dark one (#172033), WCAG's minimum for a dot, an avatar or a bar;
 *   - carries text: its ink is 4.5:1 or more on it, so a name in a calendar
 *     block and an avatar's initials read as text must;
 *   - stands apart from every other one: 15 or more apart to a reader with
 *     full colour vision, and 8 or more to one with protanopia or
 *     deuteranopia (distances in OKLab x100, colour blindness simulated at
 *     full strength, Machado 2009). Any two people on a page can be told
 *     apart, wherever on the page they meet.
 *
 * Colours of one lightness could not do the last: colour-blind readers tell
 * those apart by blue against yellow alone. So every other colour is darker,
 * with white text, and the rest lighter, with the light theme's darkest text
 * (gray-900), the same two inks the colour field marks its swatches with.
 * Tests/App/Dashboard/OnCallPersonColors.test.ts measures each of these.
 */
export const ON_CALL_PERSON_COLORS: ReadonlyArray<PersonColor> = [
  { color: "#d02010", ink: LIGHT_MARK_COLOR },
  { color: "#b5900a", ink: DARK_MARK_COLOR },
  { color: "#0c7a48", ink: LIGHT_MARK_COLOR },
  { color: "#1aa1c9", ink: DARK_MARK_COLOR },
  { color: "#1767d1", ink: LIGHT_MARK_COLOR },
  { color: "#9675fe", ink: DARK_MARK_COLOR },
  { color: "#935393", ink: LIGHT_MARK_COLOR },
  { color: "#e66694", ink: DARK_MARK_COLOR },
];

/*
 * Ids are compared the way the database writes them, so the same person
 * cannot come out two colours on two cards that spell their id differently.
 */
export function normalizeUserId(userId: string): string {
  return userId.trim().toLowerCase();
}

/*
 * A 32-bit hash: FNV-1a, then MurmurHash3's finalizer, so ids one character
 * apart land far apart. HashCode's Java-style hash does not mix that well.
 */
function hashText(text: string): number {
  let hash: number = 0x811c9dc5;

  for (let index: number = 0; index < text.length; index++) {
    hash ^= text.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }

  hash ^= hash >>> 16;
  hash = Math.imul(hash, 0x85ebca6b);
  hash ^= hash >>> 13;
  hash = Math.imul(hash, 0xc2b2ae35);
  hash ^= hash >>> 16;

  return hash >>> 0;
}

/**
 * A person's order of preference over the palette, as indexes into
 * ON_CALL_PERSON_COLORS: the first is their own colour. Each colour is
 * weighed by a hash of the person and the colour together, so everyone
 * prefers the colours in an order of their own: two people who want the same
 * first colour seldom want the same second one, and moving one of them
 * moves nobody else.
 */
export function getColorPreferences(userId: string): Array<number> {
  const id: string = normalizeUserId(userId);
  const weights: Array<number> = ON_CALL_PERSON_COLORS.map(
    (_color: PersonColor, index: number): number => {
      return hashText(`${id}#${index}`);
    },
  );

  return weights
    .map((_weight: number, index: number): number => {
      return index;
    })
    .sort((first: number, second: number): number => {
      return weights[second]! - weights[first]! || first - second;
    });
}

export interface PersonToColor {
  userId: string;
  /*
   * Since when they have been on what the page shows - on a schedule, their
   * first row in its layers. Whoever has been there longer keeps their own
   * colour. Left out (someone not saved yet, or a page that cannot know),
   * they come after everyone with a date, in user id order.
   */
  since?: Date | undefined;
}

export interface PersonColorRequest {
  people: ReadonlyArray<PersonToColor>;
  /*
   * People drawn edge to edge: who hands over to whom, and an override's
   * substitute and the person they cover. Never one colour, while the
   * palette lasts.
   */
  handOffs?: ReadonlyArray<readonly [string, string]> | undefined;
  /*
   * People drawn on one row - a layer, a schedule: kept apart when there are
   * more people on the page than colours.
   */
  groups?: ReadonlyArray<ReadonlyArray<string>> | undefined;
}

export interface UserAvatarStyle {
  backgroundColor: string;
  color: string;
}

const NO_DATE: number = Number.POSITIVE_INFINITY;

function getTime(since: Date | string | undefined): number {
  if (since === undefined || since === null) {
    return NO_DATE;
  }

  const time: number = new Date(since).getTime();

  return Number.isNaN(time) ? NO_DATE : time;
}

interface Claim {
  userId: string;
  since: number;
}

// Whoever came first, then by user id: never by where they stand in a list.
function getClaimsInOrder(people: ReadonlyArray<PersonToColor>): Array<Claim> {
  const earliest: Map<string, number> = new Map<string, number>();

  for (const person of people) {
    const userId: string = normalizeUserId(person.userId || "");

    if (!userId) {
      continue;
    }

    const since: number = getTime(person.since);
    const known: number | undefined = earliest.get(userId);

    if (known === undefined || since < known) {
      earliest.set(userId, since);
    }
  }

  return Array.from(earliest.entries())
    .map(([userId, since]: [string, number]): Claim => {
      return { userId, since };
    })
    .sort((first: Claim, second: Claim): number => {
      if (first.since !== second.since) {
        return first.since < second.since ? -1 : 1;
      }

      return first.userId < second.userId
        ? -1
        : first.userId > second.userId
          ? 1
          : 0;
    });
}

function addLink(
  links: Map<string, Set<string>>,
  first: string,
  second: string,
): void {
  if (!first || !second || first === second) {
    return;
  }

  for (const [from, to] of [
    [first, second],
    [second, first],
  ] as Array<[string, string]>) {
    const set: Set<string> = links.get(from) || new Set<string>();
    set.add(to);
    links.set(from, set);
  }
}

function copyLinks(
  links: Map<string, Set<string>>,
): Map<string, Set<string>> {
  const copy: Map<string, Set<string>> = new Map<string, Set<string>>();

  links.forEach((set: Set<string>, userId: string) => {
    copy.set(userId, new Set<string>(set));
  });

  return copy;
}

/*
 * The colours of the people on one page. Build it with PersonColors.of, or
 * add people to a page's with extend (PersonColorScope does both); read it
 * with getColor, getInk and getAvatarStyle.
 */
export default class PersonColors {
  // A page with nobody on it yet: everyone wears their own colour.
  public static readonly NOBODY: PersonColors = new PersonColors({
    colorIndexByUserId: new Map<string, number>(),
    uses: ON_CALL_PERSON_COLORS.map((): number => {
      return 0;
    }),
    handOffs: new Map<string, Set<string>>(),
    groupmates: new Map<string, Set<string>>(),
    people: [],
  });

  private readonly colorIndexByUserId: Map<string, number>;
  private readonly uses: Array<number>;
  private readonly handOffs: Map<string, Set<string>>;
  private readonly groupmates: Map<string, Set<string>>;
  private readonly people: Array<string>;
  // What someone not on the page would wear, worked out once each.
  private readonly newcomerColorIndex: Map<string, number> = new Map<
    string,
    number
  >();

  private constructor(data: {
    colorIndexByUserId: Map<string, number>;
    uses: Array<number>;
    handOffs: Map<string, Set<string>>;
    groupmates: Map<string, Set<string>>;
    people: Array<string>;
  }) {
    this.colorIndexByUserId = data.colorIndexByUserId;
    this.uses = data.uses;
    this.handOffs = data.handOffs;
    this.groupmates = data.groupmates;
    this.people = data.people;
  }

  public static of(request: PersonColorRequest): PersonColors {
    return PersonColors.NOBODY.extend(request);
  }

  /**
   * This page's colours with more people on it. Everyone already here keeps
   * their colour; the people new to it come after them, in the order the
   * request's dates and ids give.
   */
  public extend(request: PersonColorRequest): PersonColors {
    const colorIndexByUserId: Map<string, number> = new Map<string, number>(
      this.colorIndexByUserId,
    );
    const uses: Array<number> = [...this.uses];
    const handOffs: Map<string, Set<string>> = copyLinks(this.handOffs);
    const groupmates: Map<string, Set<string>> = copyLinks(this.groupmates);
    const people: Array<string> = [...this.people];

    for (const [first, second] of request.handOffs || []) {
      addLink(handOffs, normalizeUserId(first), normalizeUserId(second));
    }

    for (const group of request.groups || []) {
      const members: Array<string> = Array.from(
        new Set<string>(group.map(normalizeUserId)),
      );

      for (let index: number = 0; index < members.length; index++) {
        for (let other: number = index + 1; other < members.length; other++) {
          addLink(groupmates, members[index]!, members[other]!);
        }
      }
    }

    for (const claim of getClaimsInOrder(request.people)) {
      if (colorIndexByUserId.has(claim.userId)) {
        continue;
      }

      const colorIndex: number = PersonColors.pick({
        userId: claim.userId,
        colorIndexByUserId,
        uses,
        handOffs: handOffs.get(claim.userId),
        groupmates: groupmates.get(claim.userId),
      });

      colorIndexByUserId.set(claim.userId, colorIndex);
      uses[colorIndex] = (uses[colorIndex] || 0) + 1;
      people.push(claim.userId);
    }

    return new PersonColors({
      colorIndexByUserId,
      uses,
      handOffs,
      groupmates,
      people,
    });
  }

  /*
   * One person's colour, given the people before them. The colours are
   * weighed in this order, the first difference deciding:
   *
   *   1. how many of the people they hand over to wear it - never one, if
   *      the palette can help it;
   *   2. how many people on their own rows wear it;
   *   3. how many people on the page wear it - so nobody shares a colour
   *      while one is free, and past eight they share evenly;
   *   4. how much they like it - their own colour first.
   */
  private static pick(data: {
    userId: string;
    colorIndexByUserId: Map<string, number>;
    uses: Array<number>;
    handOffs: Set<string> | undefined;
    groupmates: Set<string> | undefined;
  }): number {
    const countWearing: (
      others: Set<string> | undefined,
      colorIndex: number,
    ) => number = (
      others: Set<string> | undefined,
      colorIndex: number,
    ): number => {
      let count: number = 0;

      others?.forEach((other: string) => {
        if (data.colorIndexByUserId.get(other) === colorIndex) {
          count++;
        }
      });

      return count;
    };

    let best: number = 0;
    let bestScore: Array<number> | null = null;

    getColorPreferences(data.userId).forEach(
      (colorIndex: number, rank: number) => {
        const score: Array<number> = [
          countWearing(data.handOffs, colorIndex),
          countWearing(data.groupmates, colorIndex),
          data.uses[colorIndex] || 0,
          rank,
        ];

        if (!bestScore || PersonColors.isBetter(score, bestScore)) {
          best = colorIndex;
          bestScore = score;
        }
      },
    );

    return best;
  }

  private static isBetter(
    score: Array<number>,
    than: Array<number>,
  ): boolean {
    for (let index: number = 0; index < score.length; index++) {
      if (score[index] !== than[index]) {
        return score[index]! < than[index]!;
      }
    }

    return false;
  }

  private getColorIndex(userId: string): number {
    const id: string = normalizeUserId(userId || "");
    const known: number | undefined = this.colorIndexByUserId.get(id);

    if (known !== undefined) {
      return known;
    }

    /*
     * Someone the page did not colour - a project member in the Add user
     * dialog, a person a later fetch brought in: the colour they would
     * wear if they joined the page now.
     */
    const cached: number | undefined = this.newcomerColorIndex.get(id);

    if (cached !== undefined) {
      return cached;
    }

    const colorIndex: number = PersonColors.pick({
      userId: id,
      colorIndexByUserId: this.colorIndexByUserId,
      uses: this.uses,
      handOffs: undefined,
      groupmates: undefined,
    });

    this.newcomerColorIndex.set(id, colorIndex);

    return colorIndex;
  }

  // The person's colour on this page, as lowercase hex.
  public getColor(userId: string): string {
    return ON_CALL_PERSON_COLORS[this.getColorIndex(userId)]!.color;
  }

  // The colour of text drawn on the person's colour: 4.5:1 or more.
  public getInk(userId: string): string {
    return ON_CALL_PERSON_COLORS[this.getColorIndex(userId)]!.ink;
  }

  /*
   * An initials avatar: the person's colour behind, their ink in front. Given
   * inline as a pair, so the avatar is the same on the light and the dark
   * theme and no card can pair a person's colour with initials that fade into
   * it. A fresh object each time, so one card cannot recolour another.
   */
  public getAvatarStyle(userId: string): UserAvatarStyle {
    const colorIndex: number = this.getColorIndex(userId);

    return {
      backgroundColor: ON_CALL_PERSON_COLORS[colorIndex]!.color,
      color: ON_CALL_PERSON_COLORS[colorIndex]!.ink,
    };
  }

  // Whether the page coloured this person (rather than working one out).
  public isOnPage(userId: string): boolean {
    return this.colorIndexByUserId.has(normalizeUserId(userId || ""));
  }

  // The people the page coloured, in the order they took their colours.
  public getPeople(): Array<string> {
    return [...this.people];
  }
}

/**
 * The people of a schedule, for its pages: every layer's, by when each person
 * joined the schedule (their earliest row in its layers; a row not saved yet
 * has no date and comes last). Each layer is a row on the page, and each
 * person hands over to the next in its turn order, the last to the first.
 */
export function getSchedulePeople(
  layers: ReadonlyArray<ReadonlyArray<OnCallDutyPolicyScheduleLayerUser>>,
): PersonColorRequest {
  const people: Array<PersonToColor> = [];
  const handOffs: Array<[string, string]> = [];
  const groups: Array<Array<string>> = [];

  for (const layerUsers of layers) {
    const turns: Array<string> = [];

    for (const layerUser of layerUsers) {
      const userId: string = getLayerUserUserId(layerUser);

      if (!userId) {
        continue;
      }

      turns.push(userId);
      people.push({
        userId,
        since: layerUser.createdAt ? new Date(layerUser.createdAt) : undefined,
      });
    }

    for (let index: number = 0; index < turns.length; index++) {
      const next: string = turns[(index + 1) % turns.length]!;

      if (turns.length > 1) {
        handOffs.push([turns[index]!, next]);
      }
    }

    groups.push(turns);
  }

  return { people, handOffs, groups };
}

/**
 * The people overrides bring to a schedule's pages: each substitute, drawn on
 * the shift of the person they cover (whose colour edges their block) - so
 * the two never wear one colour. They come after the schedule's own people,
 * by user id. A skip names no substitute: the rotation's next person covers,
 * and they are on the schedule already.
 */
export function getOverridePeople(
  records: ReadonlyArray<UserOverrideRecord>,
): PersonColorRequest {
  const people: Array<PersonToColor> = [];
  const handOffs: Array<[string, string]> = [];

  for (const record of records) {
    const substitute: string = record.routeAlertsToUserId || "";

    if (record.overrideUserId) {
      people.push({ userId: record.overrideUserId });
    }

    if (substitute) {
      people.push({ userId: substitute });

      if (record.overrideUserId) {
        handOffs.push([substitute, record.overrideUserId]);
      }
    }
  }

  return { people, handOffs };
}

/*
 * Up-to-two-letter initials for a user's avatar, derived from their name (or
 * email as a fallback). Shared by every avatar on the on-call screens so the
 * same user always shows the same initials.
 */
export function getUserInitials(name: string, email: string): string {
  const source: string = (name || email || "?").trim();
  const parts: Array<string> = source.split(/\s+/).filter(Boolean);
  if (parts.length >= 2) {
    return `${parts[0]![0]}${parts[1]![0]}`.toUpperCase();
  }
  return source.substring(0, 2).toUpperCase();
}
