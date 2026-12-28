import { CssRule, DOCS_STYLESHEET, readCssRules } from "./DocsStylesheet";
import { describe, expect, it } from "@jest/globals";

/*
 * A docs page's cards (`:::cards`) end their rows evenly. Most blocks hold
 * four cards (427 of the 752 in English), and three to a row drew the fourth
 * on a row of its own under them. The grid is six tracks wide, and each card
 * spans two of them, three or all six, by the width the grid itself has (a
 * container query) and by how many cards come after it
 * (`:nth-last-child(... of .docs-card)`).
 *
 * jsdom lays nothing out, so this does what the browser does with those
 * rules: it picks each card's span by the cascade, places the cards in rows,
 * and looks at the rows.
 */

const CSS_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const CARD: string = ".docs-cards > .docs-card";
const NTH: RegExp =
  /^:(nth-child|nth-last-child)\(\s*([^)]*?)\s+of\s+\.docs-card\s*\)/;
const TRACKS: number = 6;

interface Position {
  fromEnd: boolean;
  a: number;
  b: number;
}

interface CardSelector {
  specificity: number;
  positions: Array<Position>;
}

interface ScopedRule {
  rule: CssRule;
  // The @container condition the rule is inside, or null for every width.
  condition: string | null;
}

// The text between a block's braces, from the brace at `open`.
function blockAt(css: string, open: number): { inner: string; end: number } {
  let depth: number = 0;

  for (let index: number = open; index < css.length; index++) {
    if (css[index] === "{") {
      depth++;
    } else if (css[index] === "}") {
      depth--;

      if (depth === 0) {
        return { inner: css.slice(open + 1, index), end: index + 1 };
      }
    }
  }

  throw new Error("a block in the docs' stylesheet is never closed");
}

// The rules the cards are laid out by: the @supports block's, in order.
function readCardRules(): Array<ScopedRule> {
  const css: string = DOCS_STYLESHEET.replace(CSS_COMMENT, "");
  const header: number = css.search(
    /@supports \(container-type: inline-size\) and selector\(:nth-child\(1 of \.docs-card\)\)/,
  );

  if (header < 0) {
    throw new Error("the cards' @supports block is not in the stylesheet");
  }

  const body: string = blockAt(css, css.indexOf("{", header)).inner;
  const rules: Array<ScopedRule> = [];
  let index: number = 0;

  while (body.indexOf("{", index) >= 0) {
    const open: number = body.indexOf("{", index);
    const prelude: string = body.slice(index, open).trim();
    const block: { inner: string; end: number } = blockAt(body, open);

    if (prelude.startsWith("@container")) {
      const condition: string = prelude.slice("@container".length).trim();

      for (const rule of readCssRules(block.inner)) {
        rules.push({ rule: rule, condition: condition });
      }
    } else {
      for (const rule of readCssRules(`${prelude} {${block.inner}}`)) {
        rules.push({ rule: rule, condition: null });
      }
    }

    index = block.end;
  }

  return rules;
}

// Whether a container query's condition holds for a grid this wide.
function holdsAt(condition: string, widthInRem: number): boolean {
  const between: RegExpMatchArray | null = condition.match(
    /^\(\s*([\d.]+)rem\s*<=\s*width\s*<\s*([\d.]+)rem\s*\)$/,
  );

  if (between) {
    return widthInRem >= Number(between[1]) && widthInRem < Number(between[2]);
  }

  const from: RegExpMatchArray | null = condition.match(
    /^\(\s*width\s*>=\s*([\d.]+)rem\s*\)$/,
  );

  if (from) {
    return widthInRem >= Number(from[1]);
  }

  throw new Error(`a container query this test cannot read: ${condition}`);
}

function parseAnB(text: string): { a: number; b: number } {
  const compact: string = text.replace(/\s+/g, "");

  if (compact === "odd") {
    return { a: 2, b: 1 };
  }

  if (compact === "even") {
    return { a: 2, b: 0 };
  }

  const match: RegExpMatchArray | null = compact.match(
    /^(?:([+-]?\d*)n)?([+-]?\d+)?$/,
  );

  if (!match || compact.length === 0) {
    throw new Error(`an An+B this test cannot read: ${text}`);
  }

  const coefficient: string | undefined = match[1];
  let a: number = 0;

  if (coefficient !== undefined) {
    a =
      coefficient === "" || coefficient === "+"
        ? 1
        : coefficient === "-"
          ? -1
          : Number(coefficient);
  }

  return { a: a, b: match[2] === undefined ? 0 : Number(match[2]) };
}

// A card rule's selector, or null for one that is not about the cards.
function parseCardSelector(selector: string): CardSelector | null {
  if (!selector.startsWith(CARD)) {
    return null;
  }

  const positions: Array<Position> = [];
  let rest: string = selector.slice(CARD.length);

  while (rest.length > 0) {
    const match: RegExpMatchArray | null = rest.match(NTH);

    if (!match) {
      throw new Error(`a card selector this test cannot read: ${selector}`);
    }

    positions.push({
      fromEnd: match[1] === "nth-last-child",
      ...parseAnB(match[2]!),
    });
    rest = rest.slice(match[0].length);
  }

  /*
   * .docs-cards and .docs-card, then for each :nth-*(... of .docs-card) the
   * pseudo-class and the class inside it.
   */
  return { specificity: 2 + 2 * positions.length, positions: positions };
}

function isAt(position: Position, card: number, cards: number): boolean {
  const index: number = position.fromEnd ? cards - card + 1 : card;

  if (position.a === 0) {
    return index === position.b;
  }

  const step: number = (index - position.b) / position.a;

  return Number.isInteger(step) && step >= 0;
}

// How many of the grid's tracks card `card` (from 1) of `cards` spans.
function spanOf(
  rules: Array<ScopedRule>,
  widthInRem: number,
  card: number,
  cards: number,
): number {
  let winner: { specificity: number; value: string } | null = null;

  for (const { rule, condition } of rules) {
    if (condition !== null && !holdsAt(condition, widthInRem)) {
      continue;
    }

    const value: string | undefined = rule.declarations
      .filter(([name]: [string, string]): boolean => {
        return name === "grid-column";
      })
      .map(([, declared]: [string, string]): string => {
        return declared;
      })
      .pop();

    if (value === undefined) {
      continue;
    }

    let specificity: number = -1;

    for (const selector of rule.selectors) {
      const parsed: CardSelector | null = parseCardSelector(selector);

      if (
        parsed &&
        parsed.positions.every((position: Position): boolean => {
          return isAt(position, card, cards);
        })
      ) {
        specificity = Math.max(specificity, parsed.specificity);
      }
    }

    // A later rule wins a tie.
    if (specificity >= 0 && (!winner || specificity >= winner.specificity)) {
      winner = { specificity: specificity, value: value };
    }
  }

  const span: RegExpMatchArray | null = winner
    ? winner.value.match(/^span (\d+)$/)
    : null;

  if (!span) {
    throw new Error(
      `card ${card} of ${cards} has no span of the grid's tracks`,
    );
  }

  return Number(span[1]);
}

// The cards in each row, as the grid places them one after another.
function rowsOf(spans: Array<number>): Array<Array<number>> {
  const rows: Array<Array<number>> = [];
  let row: Array<number> = [];
  let used: number = 0;

  for (const span of spans) {
    if (used + span > TRACKS) {
      rows.push(row);
      row = [];
      used = 0;
    }

    row.push(span);
    used += span;
  }

  if (row.length > 0) {
    rows.push(row);
  }

  return rows;
}

function layOut(widthInRem: number, cards: number): Array<Array<number>> {
  const rules: Array<ScopedRule> = readCardRules();
  const spans: Array<number> = [];

  for (let card: number = 1; card <= cards; card++) {
    spans.push(spanOf(rules, widthInRem, card, cards));
  }

  return rowsOf(spans);
}

function cardsPerRow(widthInRem: number, cards: number): Array<number> {
  return layOut(widthInRem, cards).map((row: Array<number>): number => {
    return row.length;
  });
}

/*
 * How many cards a row of the grid without container queries holds, the
 * one an older browser keeps: repeat(auto-fill, minmax(14.5rem, 1fr)) with
 * a 0.875rem gap.
 */
function fallbackColumns(widthInRem: number): number {
  return Math.max(1, Math.floor((widthInRem + 0.875) / (14.5 + 0.875)));
}

// A phone's column, a narrow one, beside the contents, a wide one.
const WIDTHS_IN_REM: Array<number> = [20, 36, 50, 64];
const CARD_COUNTS: Array<number> = Array.from(
  { length: 15 },
  (_value: unknown, index: number): number => {
    return index + 1;
  },
);

describe("a docs page's cards", () => {
  it("lay out on six tracks when the browser has container queries", () => {
    const grid: CssRule | undefined = readCardRules()
      .map((scoped: ScopedRule): CssRule => {
        return scoped.rule;
      })
      .find((rule: CssRule): boolean => {
        return rule.selectors.includes(".docs-cards");
      });

    expect(grid?.declarations).toContainEqual([
      "grid-template-columns",
      `repeat(${TRACKS}, minmax(0, 1fr))`,
    ]);
    expect(grid?.declarations).toContainEqual([
      "container-type",
      "inline-size",
    ]);
  });

  it.each(WIDTHS_IN_REM)(
    "end every row evenly in a grid %srem wide, however many cards there are",
    (widthInRem: number) => {
      for (const cards of CARD_COUNTS) {
        const rows: Array<Array<number>> = layOut(widthInRem, cards);

        for (const row of rows) {
          expect({
            cards,
            row,
            filled: row.reduce((sum: number, span: number): number => {
              return sum + span;
            }, 0),
          }).toEqual({ cards, row, filled: TRACKS });
          // Never more to a row than the grid an older browser keeps fits.
          expect(row.length).toBeLessThanOrEqual(fallbackColumns(widthInRem));
        }
      }
    },
  );

  it("are three to a row beside the contents, a short last row shared out", () => {
    // Before, four cards drew three and then one: [3, 1].
    expect(cardsPerRow(50, 4)).toEqual([2, 2]);
    expect(cardsPerRow(50, 1)).toEqual([1]);
    expect(cardsPerRow(50, 2)).toEqual([2]);
    expect(cardsPerRow(50, 3)).toEqual([3]);
    expect(cardsPerRow(50, 5)).toEqual([3, 2]);
    expect(cardsPerRow(50, 6)).toEqual([3, 3]);
    expect(cardsPerRow(50, 7)).toEqual([3, 2, 2]);
    expect(cardsPerRow(50, 8)).toEqual([3, 3, 2]);
    expect(cardsPerRow(50, 11)).toEqual([3, 3, 3, 2]);
    expect(cardsPerRow(50, 15)).toEqual([3, 3, 3, 3, 3]);
  });

  it("are two to a row in a narrower grid, and one to a row on a phone", () => {
    expect(cardsPerRow(36, 3)).toEqual([2, 1]);
    expect(cardsPerRow(36, 4)).toEqual([2, 2]);
    expect(cardsPerRow(36, 5)).toEqual([2, 2, 1]);
    expect(cardsPerRow(20, 4)).toEqual([1, 1, 1, 1]);
  });
});
