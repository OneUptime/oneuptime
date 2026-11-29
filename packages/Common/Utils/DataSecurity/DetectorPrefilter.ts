import { DIGIT_ZEROS } from "./DigitReadings";
import { getBuiltInDetectorsOf } from "./Detectors/Index";
import { FULLWIDTH_FORMS, NUMBER_DASHES } from "./FullwidthForms";
import { ScanDetector } from "./TextScanner";
import CharacterSet from "../LinearRegExp/CharacterSet";
import { parsePattern, PatternFlags } from "../LinearRegExp/Parser";
import { SetNode, SyntaxNode } from "../LinearRegExp/Syntax";

/*
 * A DATA TYPE'S PATTERNS, FOR THE DATABASE TO NARROW A SEARCH BY.
 *
 * Looking for the telemetry records that carry a finding's data - an IP
 * address in a service's log lines - used to read the newest few hundred
 * records with any value at the place, and check each one here. In a busy
 * service those are the last seconds of its logs, and a type that turns up
 * in one line of four hundred was never among them (issue #9549). This
 * turns the type's own detectors into one regular expression ClickHouse can
 * run (RE2), so the database hands over only records that could hold it,
 * and each is still checked here with the detector itself.
 *
 * RE2 has no look-arounds and no back-references, and its \s and its case
 * folding are not JavaScript's, so the expression is written to match at
 * least everything the detector's pattern matches - more is fine, never
 * less - read from the pattern's syntax tree (LinearRegExp/Parser):
 *
 *  - a look-behind at the pattern's start and a look-ahead at its end are
 *    read as part of the match - the text is right there - so a type whose
 *    words sit in one (cvv: 123) still narrows by them;
 *  - every other look-around, and ^, $, \b and \B, are left out: each only
 *    narrows a match;
 *  - a back-reference becomes an optional copy of the group it names;
 *  - every character class, \s and the dot included, is written out as the
 *    code points JavaScript gives it, and a class holding UTF-16 surrogates
 *    takes every character beyond U+FFFF in their place;
 *  - a repeat beyond RE2's limit of 1000 has no upper bound, and an
 *    expression RE2 would have no room to compile has no counted repeats
 *    (MAX_PREFILTER_RE2_SIZE);
 *  - case-insensitivity is RE2's (?i), which folds at least what
 *    JavaScript's i flag does.
 *
 * Anything it cannot write so - a u or v flag, a pattern the parser
 * refuses - gives no expression, and the search reads every record with a
 * value there, as it did.
 */

// RE2's largest repeat count.
export const RE2_MAX_REPEAT: number = 1000;

/*
 * What a detector that reads a text with its percent-escapes read also
 * finds in (readsPercentEncoded, #10467): a text holding an escape - of an
 * ASCII character, or a byte of a character's UTF-8 spelling, both of
 * which PercentDecodedText reads (#11032) - since what the reading finds
 * and the text as written does not, it finds because of one. The search
 * then hands over every record holding one, and each is checked by the
 * detector itself: more is fine, never less.
 */
export const PERCENT_ESCAPE_PREFILTER: string = "\\x{25}[0-9A-Fa-f][0-9A-Fa-f]";

/*
 * What a detector that reads every script's digits by their values also
 * finds in (readsDigitsOfEveryScript, #10960): a text holding a digit of a
 * script other than ASCII - one of the 36 others of DigitReadings - since
 * what those readings find and the text as written does not, they find
 * because of one. More is fine, never less.
 */
export const DIGIT_OF_EVERY_SCRIPT_PREFILTER: string = `[${DIGIT_ZEROS.filter(
  (zero: number): boolean => {
    return zero !== 0x30;
  },
)
  .map((zero: number): string => {
    return `\\x{${zero.toString(16).toUpperCase()}}-\\x{${(zero + 9)
      .toString(16)
      .toUpperCase()}}`;
  })
  .join("")}]`;

/*
 * What a detector that reads a number's fullwidth forms also finds in
 * (readsFullwidthForms, #11115): a text holding one of those forms - the
 * plus sign, the hyphen, a parenthesis, the full stop, the solidus or the
 * ideographic space - right beside a digit of any script, or another dash
 * between two digits (#11385: ー, ‐, ‑, ‒, –, −), since only such a text
 * is read so (FullwidthForms), and what that reading finds and the
 * text as written does not, it finds because of one. A form beside an
 * escape the text as its escapes read places beside a digit is a text
 * holding an escape, which PERCENT_ESCAPE_PREFILTER takes: every such
 * detector reads those too. More is fine, never less.
 */
const ANY_DIGIT_CLASS: string = `[${DIGIT_ZEROS.map((zero: number): string => {
  return `\\x{${zero.toString(16).toUpperCase()}}-\\x{${(zero + 9)
    .toString(16)
    .toUpperCase()}}`;
}).join("")}]`;

const FULLWIDTH_FORM_CLASS: string = `[${FULLWIDTH_FORMS.map(
  (form: number): string => {
    return `\\x{${form.toString(16).toUpperCase()}}`;
  },
).join("")}]`;

// The other dashes a number's groups are set apart by, read between two digits (#11385).
const NUMBER_DASH_CLASS: string = `[${NUMBER_DASHES.map(
  (dash: number): string => {
    return `\\x{${dash.toString(16).toUpperCase()}}`;
  },
).join("")}]`;

export const FULLWIDTH_FORM_PREFILTER: string = `${FULLWIDTH_FORM_CLASS}${ANY_DIGIT_CLASS}|${ANY_DIGIT_CLASS}${FULLWIDTH_FORM_CLASS}|${ANY_DIGIT_CLASS}${NUMBER_DASH_CLASS}${ANY_DIGIT_CLASS}`;

/*
 * What a detector that reads a value typed in fullwidth letters also finds
 * in (readsFullwidthLetters, #11385): a text holding some of such a value
 * - a fullwidth Latin letter beside another, beside a fullwidth digit or
 * beside the fullwidth "@", or that "@" beside a letter or a digit of
 * either width - since only such a text is read so (FullwidthForms'
 * holdsFullwidthLettersOfAValue). More is fine, never less.
 */
const FULLWIDTH_LETTER_CLASS: string =
  "[\\x{FF21}-\\x{FF3A}\\x{FF41}-\\x{FF5A}]";
const FULLWIDTH_DIGIT_OR_AT_CLASS: string = "[\\x{FF10}-\\x{FF19}\\x{FF20}]";
const LETTER_OR_DIGIT_OF_EITHER_WIDTH_CLASS: string =
  "[0-9A-Za-z\\x{FF10}-\\x{FF19}]";

export const FULLWIDTH_LETTERS_PREFILTER: string = [
  `${FULLWIDTH_LETTER_CLASS}[\\x{FF10}-\\x{FF19}\\x{FF20}-\\x{FF3A}\\x{FF41}-\\x{FF5A}]`,
  `${FULLWIDTH_DIGIT_OR_AT_CLASS}${FULLWIDTH_LETTER_CLASS}`,
  `\\x{FF20}${LETTER_OR_DIGIT_OF_EITHER_WIDTH_CLASS}`,
  `${LETTER_OR_DIGIT_OF_EITHER_WIDTH_CLASS}\\x{FF20}`,
].join("|");

/*
 * What a detector that reads a text as a URL's query string reads it also
 * finds in (readsPlusAsSpace, #11199): its own pattern with a "+" taken
 * wherever it takes a space - card=4111+1111+1111+1111 - since the reading
 * reads a "+" between two characters of a value as one, and nothing else
 * that is no escape. A text holding an escape too is taken by
 * PERCENT_ESCAPE_PREFILTER, which every such detector reads. Written from
 * the pattern itself rather than as any "+", which a timestamp's offset
 * (+00:00) puts in most records, so the search still narrows.
 */
export interface PrefilterReading {
  plusAsSpace?: boolean | undefined;
}

// The longest expression handed to the database.
export const MAX_PREFILTER_LENGTH: number = 32_768;

/*
 * RE2'S PROGRAM SIZE. RE2 compiles an expression to a program in which a
 * counted repeat is as many copies of what it repeats, and refuses one past
 * the memory it is given: "pattern too large - compile failed". On
 * ClickHouse 26.7, 600 copies of [a-z]{1000} compile and 800 do not, nor
 * 80 of the dot's {1000} as it is written here. A project's own type can
 * repeat that much within MAX_PREFILTER_LENGTH, and ClickHouse quotes an
 * expression it refuses, whole, in its Error line and in system.query_log's
 * exception (#11623). So an expression whose program re2ProgramSize reckons
 * past this is written with its counted repeats as the * and + they loosen
 * to - more is fine, never less - and one still past it gives none. The
 * reckoning counts high: an ASCII character is one instruction, as it is to
 * RE2, and a range past ASCII, or a negated set, sixteen.
 */
export const MAX_PREFILTER_RE2_SIZE: number = 200_000;

// What a range of code points past ASCII is reckoned to cost RE2: its UTF-8 bytes' ranges, at most.
const RE2_WIDE_RANGE_SIZE: number = 16;

// The ASCII letters whose other cases are past ASCII: K and k (the Kelvin sign), S and s (the long s).
const FOLDS_PAST_ASCII: ReadonlyArray<number> = [0x4b, 0x6b, 0x53, 0x73];

// What opens a counted repeat, as against the braces of a name (\p{Greek}).
const COUNT_OPENING: RegExp = /^\{\d/;

/*
 * About how many instructions RE2 compiles an expression to - at least as
 * many as it does - for an expression in the syntax this writes: \x{...},
 * sets, (?:, (?i:, (?-i: and (?s: groups, |, and *, +, ?, {n}, {n,} and
 * {n,m}. An escape it does not write (\d, \pL) is reckoned a wide class.
 */
export function re2ProgramSize(expression: string): number {
  let index: number = 0;

  const readCodePoint: () => number = (): number => {
    if (expression.startsWith("\\x{", index)) {
      const end: number = expression.indexOf("}", index);
      const codePoint: number = parseInt(expression.slice(index + 3, end), 16);

      index = end + 1;
      return codePoint;
    }

    const codePoint: number = expression.codePointAt(index)!;

    index += codePoint > 0xffff ? 2 : 1;
    return codePoint;
  };

  const readSet: (ignoreCase: boolean) => number = (
    ignoreCase: boolean,
  ): number => {
    index++;

    const negate: boolean = expression[index] === "^";

    if (negate) {
      index++;
    }

    let size: number = 0;
    let ranges: number = 0;
    let foldsPastAscii: boolean = false;

    while (index < expression.length && expression[index] !== "]") {
      const first: number = readCodePoint();
      let last: number = first;

      if (expression[index] === "-" && expression[index + 1] !== "]") {
        index++;
        last = readCodePoint();
      }

      size += last <= 0x7f ? 1 : RE2_WIDE_RANGE_SIZE;
      ranges++;
      foldsPastAscii =
        foldsPastAscii ||
        FOLDS_PAST_ASCII.some((codePoint: number): boolean => {
          return codePoint >= first && codePoint <= last;
        });
    }

    index++;

    // A negated set is its complement: a range more, past ASCII.
    if (negate) {
      return (ranges + 1) * RE2_WIDE_RANGE_SIZE;
    }

    // Folded, each range takes its other case, and k and s ones past ASCII too.
    if (ignoreCase) {
      return size * 2 + (foldsPastAscii ? RE2_WIDE_RANGE_SIZE : 0);
    }

    return size;
  };

  // An atom, as its quantifier, if any, repeats it.
  const readQuantified: (atom: number) => number = (atom: number): number => {
    const next: string | undefined = expression[index];

    if (next === "*" || next === "+" || next === "?") {
      index++;
      return atom + 1;
    }

    if (next !== "{") {
      return atom;
    }

    const end: number = expression.indexOf("}", index);
    const [low, high] = expression.slice(index + 1, end).split(",") as [
      string,
      string | undefined,
    ];
    const min: number = Number(low);

    index = end + 1;

    if (high === undefined) {
      return atom * min;
    }

    if (high === "") {
      return atom * (min + 1) + 1;
    }

    const max: number = Number(high);

    return atom * max + (max - min);
  };

  const readAlternation: (ignoreCase: boolean) => number = (
    ignoreCase: boolean,
  ): number => {
    let size: number = 0;

    while (index < expression.length && expression[index] !== ")") {
      const character: string = expression[index]!;
      let atom: number;

      if (character === "|") {
        size++;
        index++;
        continue;
      }

      if (character === "(") {
        const opening: string = expression.startsWith("(?", index)
          ? expression.slice(index, expression.indexOf(":", index) + 1)
          : "(";

        index += opening.length;
        atom = readAlternation(
          opening === "(?i:" ? true : opening === "(?-i:" ? false : ignoreCase,
        );
        index++;
      } else if (character === "[") {
        atom = readSet(ignoreCase);
      } else if (character === ".") {
        index++;
        atom = 3 * RE2_WIDE_RANGE_SIZE;
      } else if (character === "\\" && !expression.startsWith("\\x{", index)) {
        index += 2;

        // \p{Greek}: the name's braces are no repeat.
        if (
          expression[index] === "{" &&
          !COUNT_OPENING.test(expression.slice(index))
        ) {
          index = expression.indexOf("}", index) + 1;
        }

        atom = 4 * RE2_WIDE_RANGE_SIZE;
      } else {
        const codePoint: number = readCodePoint();
        const isLetter: boolean =
          (codePoint >= 0x41 && codePoint <= 0x5a) ||
          (codePoint >= 0x61 && codePoint <= 0x7a);

        if (codePoint > 0x7f) {
          atom = 4;
        } else if (ignoreCase && FOLDS_PAST_ASCII.includes(codePoint)) {
          atom = RE2_WIDE_RANGE_SIZE;
        } else {
          atom = ignoreCase && isLetter ? 2 : 1;
        }
      }

      size += readQuantified(atom);
    }

    return size;
  };

  const size: number = readAlternation(false);

  return Number.isFinite(size) ? size : Number.POSITIVE_INFINITY;
}

/*
 * The expression, or - when RE2 would have no room for its program
 * (MAX_PREFILTER_RE2_SIZE) - the same with each counted repeat loosened to
 * the * or + RE2 compiles as one copy: null when even that has no room.
 */
export function withinRe2ProgramSize(
  expression: string,
  maxSize: number = MAX_PREFILTER_RE2_SIZE,
): string | null {
  if (re2ProgramSize(expression) <= maxSize) {
    return expression;
  }

  const loosened: string = expression.replace(
    /\\x\{[0-9A-Fa-f]+\}|\\.|\{(\d+)(?:,\d*)?\}/g,
    (token: string, min: string | undefined): string => {
      if (min === undefined) {
        return token;
      }

      return Number(min) === 0 ? "*" : "+";
    },
  );

  return re2ProgramSize(loosened) <= maxSize ? loosened : null;
}

const SPACE: number = 0x20;
const PLUS: number = 0x2b;

const HIGH_SURROGATE_FIRST: number = 0xd800;
const LOW_SURROGATE_FIRST: number = 0xdc00;
const SURROGATE_LAST: number = 0xdfff;
const FIRST_ASTRAL: number = 0x10000;
const LAST_CODE_POINT: number = 0x10ffff;

class NotWritable extends Error {}

function hex(codePoint: number): string {
  return `\\x{${codePoint.toString(16).toUpperCase()}}`;
}

function isPlainCharacter(codePoint: number): boolean {
  return (
    (codePoint >= 0x30 && codePoint <= 0x39) ||
    (codePoint >= 0x41 && codePoint <= 0x5a) ||
    (codePoint >= 0x61 && codePoint <= 0x7a)
  );
}

function literal(codePoint: number): string {
  return isPlainCharacter(codePoint)
    ? String.fromCodePoint(codePoint)
    : hex(codePoint);
}

function isHighSurrogate(codeUnit: number): boolean {
  return codeUnit >= HIGH_SURROGATE_FIRST && codeUnit < LOW_SURROGATE_FIRST;
}

function isLowSurrogate(codeUnit: number): boolean {
  return codeUnit >= LOW_SURROGATE_FIRST && codeUnit <= SURROGATE_LAST;
}

// Any one character beyond U+FFFF: what a lone surrogate stands for here.
const ANY_ASTRAL: string = `[${hex(FIRST_ASTRAL)}-${hex(LAST_CODE_POINT)}]`;

/*
 * A class's members as RE2 writes them: the code points JavaScript gives
 * it, surrogates taken out - for a class written as itself, every
 * character beyond U+FFFF takes their place.
 */
function writeSet(set: CharacterSet, negate: boolean): string {
  const ranges: ReadonlyArray<number> = set.ranges;
  const parts: Array<string> = [];
  let hadSurrogates: boolean = false;

  const add: (first: number, last: number) => void = (
    first: number,
    last: number,
  ): void => {
    if (first > last) {
      return;
    }

    parts.push(first === last ? hex(first) : `${hex(first)}-${hex(last)}`);
  };

  for (let index: number = 0; index < ranges.length; index += 2) {
    const first: number = ranges[index]!;
    const last: number = ranges[index + 1]!;

    if (last < HIGH_SURROGATE_FIRST || first > SURROGATE_LAST) {
      add(first, last);
      continue;
    }

    hadSurrogates = true;
    add(first, HIGH_SURROGATE_FIRST - 1);
    add(SURROGATE_LAST + 1, last);
  }

  if (negate) {
    // [^...] in RE2 takes every character beyond U+FFFF already.
    return parts.length > 0 ? `[^${parts.join("")}]` : "(?s:.)";
  }

  if (hadSurrogates) {
    parts.push(`${hex(FIRST_ASTRAL)}-${hex(LAST_CODE_POINT)}`);
  }

  if (parts.length === 0) {
    // A class of nothing: the pattern can match nothing, and is no prefilter.
    throw new NotWritable("An empty class.");
  }

  return `[${parts.join("")}]`;
}

function withCase(
  text: string,
  ignoreCase: boolean,
  outerIgnoreCase: boolean,
): string {
  if (ignoreCase === outerIgnoreCase || text.length === 0) {
    return text;
  }

  return ignoreCase ? `(?i:${text})` : `(?-i:${text})`;
}

function quantifier(min: number, max: number): string {
  const low: number = Math.min(min, RE2_MAX_REPEAT);
  const isUnbounded: boolean =
    !Number.isFinite(max) || max > RE2_MAX_REPEAT || max < min;

  if (isUnbounded) {
    if (low === 0) {
      return "*";
    }

    return low === 1 ? "+" : `{${low},}`;
  }

  if (low === 0 && max === 1) {
    return "?";
  }

  return low === max ? `{${low}}` : `{${low},${max}}`;
}

/*
 * What RE2 counts a repeat as written here against its budget (below): the
 * upper bound of {n} and {m,n}, the lower of {m,} - and nothing for *, + and
 * ?, which RE2 does not count as a repeat at all (they are no kRegexpRepeat).
 */
function re2RepeatCount(min: number, max: number): number {
  const written: string = quantifier(min, max);

  if (written === "*" || written === "+" || written === "?") {
    return 0;
  }

  const bounds: Array<number> = written
    .slice(1, -1)
    .split(",")
    .filter((bound: string): boolean => {
      return bound.length > 0;
    })
    .map(Number);

  return written.endsWith(",}") ? bounds[0]! : bounds[bounds.length - 1]!;
}

/*
 * RE2's REPEAT BUDGET. RE2 refuses an expression whose nested repeats count
 * past 1000 between them - "invalid repetition size" - however each is
 * written: it divides 1000 by each repeat's count on the way in (its
 * RepetitionWalker), and refuses the expression once that comes to 0, so
 * (?:[0-9]{3}){1,500} is refused where (?:[0-9]{3}){1,300} is not. A
 * project's own type can nest them so (an account number of groups), and
 * ClickHouse quotes an expression it refuses, whole, in its Error line and
 * in system.query_log's exception (#11623). So a repeat that would spend
 * the last of the budget is written as the * or + RE2 does not count:
 * more is fine, never less.
 */
function writeNode(
  node: SyntaxNode,
  outerIgnoreCase: boolean,
  repeatBudget: number = RE2_MAX_REPEAT,
): string {
  switch (node.kind) {
    case "Empty":
    case "Assertion":
    case "Lookaround":
      return "";
    case "Character":
      return withCase(
        isHighSurrogate(node.codeUnit) || isLowSurrogate(node.codeUnit)
          ? ANY_ASTRAL
          : literal(node.codeUnit),
        node.ignoreCase,
        outerIgnoreCase,
      );
    case "Set":
      return withCase(
        writeSet(node.set, node.negate),
        node.ignoreCase,
        outerIgnoreCase,
      );
    case "Group": {
      const body: string = writeNode(node.body, outerIgnoreCase, repeatBudget);

      return body ? `(?:${body})` : "";
    }
    case "Repeat": {
      const count: number = re2RepeatCount(node.min, node.max);
      const left: number =
        count > 0 ? Math.floor(repeatBudget / count) : repeatBudget;

      if (left === 0) {
        const body: string = writeNode(
          node.body,
          outerIgnoreCase,
          repeatBudget,
        );

        return body ? `(?:${body})${node.min === 0 ? "*" : "+"}` : "";
      }

      const body: string = writeNode(node.body, outerIgnoreCase, left);

      return body ? `(?:${body})${quantifier(node.min, node.max)}` : "";
    }
    case "Alternation": {
      const options: Array<string> = node.options.map(
        (option: SyntaxNode): string => {
          return writeNode(option, outerIgnoreCase, repeatBudget);
        },
      );

      // An option that can match nothing at all makes the whole optional.
      return `(?:${options.join("|")})`;
    }
    case "Sequence":
      return writeSequence(node.items, outerIgnoreCase, repeatBudget);
    default:
      throw new NotWritable("A node the writer does not know.");
  }
}

/*
 * A sequence's items one after another, a surrogate pair written as the one
 * character beyond U+FFFF it is.
 */
function writeSequence(
  items: ReadonlyArray<SyntaxNode>,
  outerIgnoreCase: boolean,
  repeatBudget: number,
): string {
  let text: string = "";

  for (let index: number = 0; index < items.length; index++) {
    const item: SyntaxNode = items[index]!;
    const next: SyntaxNode | undefined = items[index + 1];

    if (
      item.kind === "Character" &&
      next?.kind === "Character" &&
      isHighSurrogate(item.codeUnit) &&
      isLowSurrogate(next.codeUnit) &&
      item.ignoreCase === next.ignoreCase
    ) {
      const codePoint: number =
        FIRST_ASTRAL +
        (item.codeUnit - HIGH_SURROGATE_FIRST) * 0x400 +
        (next.codeUnit - LOW_SURROGATE_FIRST);

      text += withCase(hex(codePoint), item.ignoreCase, outerIgnoreCase);
      index++;
      continue;
    }

    text += writeNode(item, outerIgnoreCase, repeatBudget);
  }

  return text;
}

interface GroupSpan {
  index: number;
  name: string | null;
  // The group's own text, between its opening and its ")".
  inner: string;
}

interface OpenGroup {
  // Its number when it captures; null for (?:...) and the look-arounds.
  index: number | null;
  name: string | null;
  innerStart: number;
}

function isZeroWidth(node: SyntaxNode): boolean {
  return (
    node.kind === "Lookaround" ||
    node.kind === "Assertion" ||
    node.kind === "Empty"
  );
}

/*
 * A pattern whose words sit in a look-behind at its start - (?<=cvv: )[0-9]{3}
 * - or in a look-ahead at its end keeps them: the text before or after the
 * match is right there, so it can be read as part of it, and the expression
 * still matches every text the pattern does. One look-behind and one
 * look-ahead are kept so - two that start at the same place overlap - and
 * any other look-around is left out.
 */
function withEdgeLookaroundsRead(root: SyntaxNode): SyntaxNode {
  if (root.kind !== "Sequence") {
    return root;
  }

  const items: ReadonlyArray<SyntaxNode> = root.items;
  const firstConsumed: number = items.findIndex((item: SyntaxNode): boolean => {
    return !isZeroWidth(item);
  });

  if (firstConsumed < 0) {
    return root;
  }

  let lastConsumed: number = items.length - 1;

  while (isZeroWidth(items[lastConsumed]!)) {
    lastConsumed--;
  }

  // Every other zero-width item would be written as nothing anyway.
  const before: SyntaxNode | undefined = items
    .slice(0, firstConsumed)
    .find((item: SyntaxNode): boolean => {
      return item.kind === "Lookaround" && item.behind && !item.negate;
    });
  const after: SyntaxNode | undefined = items
    .slice(lastConsumed + 1)
    .find((item: SyntaxNode): boolean => {
      return item.kind === "Lookaround" && !item.behind && !item.negate;
    });

  const asRead: (node: SyntaxNode | undefined) => Array<SyntaxNode> = (
    node: SyntaxNode | undefined,
  ): Array<SyntaxNode> => {
    return node?.kind === "Lookaround"
      ? [{ kind: "Group", captureIndex: 0, name: null, body: node.body }]
      : [];
  };

  return {
    kind: "Sequence",
    items: [
      ...asRead(before),
      ...items.slice(firstConsumed, lastConsumed + 1),
      ...asRead(after),
    ],
  };
}

/*
 * Whether a node can match the empty text, as it is written for RE2: an
 * expression that can is no narrowing at all.
 */
function canMatchEmpty(node: SyntaxNode): boolean {
  switch (node.kind) {
    case "Character":
    case "Set":
      return false;
    case "Group":
      return canMatchEmpty(node.body);
    case "Repeat":
      return node.min === 0 || canMatchEmpty(node.body);
    case "Alternation":
      return node.options.some(canMatchEmpty);
    case "Sequence":
      return node.items.every(canMatchEmpty);
    default:
      return true;
  }
}

/*
 * Each capturing group's text, numbered as JavaScript numbers them, and
 * whether the pattern has named ones. Escapes and classes are stepped over
 * as JavaScript reads them.
 */
function readGroups(source: string): {
  groups: Map<number, GroupSpan>;
  count: number;
  hasNamed: boolean;
} {
  const groups: Map<number, GroupSpan> = new Map();
  const open: Array<OpenGroup> = [];
  let count: number = 0;
  let hasNamed: boolean = false;
  let inClass: boolean = false;

  for (let position: number = 0; position < source.length; position++) {
    const character: string = source[position]!;

    if (character === "\\") {
      position++;
      continue;
    }

    if (inClass) {
      inClass = character !== "]";
      continue;
    }

    if (character === "[") {
      inClass = true;
      continue;
    }

    if (character === "(") {
      if (source[position + 1] !== "?") {
        count++;
        open.push({ index: count, name: null, innerStart: position + 1 });
        continue;
      }

      const named: RegExpMatchArray | null = source
        .slice(position)
        .match(/^\(\?<([A-Za-z_$][A-Za-z0-9_$]*)>/);

      if (named) {
        count++;
        hasNamed = true;
        open.push({
          index: count,
          name: named[1]!,
          innerStart: position + named[0].length,
        });
        continue;
      }

      open.push({ index: null, name: null, innerStart: position + 1 });
      continue;
    }

    if (character === ")") {
      const group: OpenGroup | undefined = open.pop();

      if (group?.index) {
        groups.set(group.index, {
          index: group.index,
          name: group.name,
          inner: source.slice(group.innerStart, position),
        });
      }
    }
  }

  return { groups, count, hasNamed };
}

// How many times back-references inside back-references are followed.
const MAX_BACK_REFERENCE_DEPTH: number = 8;

/*
 * The pattern with each back-reference - \1, \k<name> - written as an
 * optional copy of the group it names: the copy matches whatever the group
 * matched, and nothing when the group took no part.
 */
export function expandBackReferences(
  source: string,
  depth: number = 0,
): string {
  const { groups, count, hasNamed } = readGroups(source);

  if (count === 0) {
    return source;
  }

  if (depth > MAX_BACK_REFERENCE_DEPTH) {
    throw new NotWritable("Back-references nested too deep.");
  }

  const byName: Map<string, GroupSpan> = new Map();

  for (const group of groups.values()) {
    if (group.name) {
      byName.set(group.name, group);
    }
  }

  const copyOf: (group: GroupSpan | undefined) => string = (
    group: GroupSpan | undefined,
  ): string => {
    return group
      ? `(?:${expandBackReferences(group.inner, depth + 1)})?`
      : "(?:)";
  };

  let written: string = "";
  let inClass: boolean = false;

  for (let position: number = 0; position < source.length; position++) {
    const character: string = source[position]!;

    if (character !== "\\") {
      if (inClass) {
        inClass = character !== "]";
      } else if (character === "[") {
        inClass = true;
      }

      written += character;
      continue;
    }

    const next: string = source[position + 1] || "";

    if (!inClass && next >= "1" && next <= "9") {
      const digits: string = (source.slice(position + 1).match(/^[0-9]+/) || [
        "",
      ])[0];
      const number: number = Number(digits);

      if (number <= count) {
        written += copyOf(groups.get(number));
        position += digits.length;
        continue;
      }
    }

    if (!inClass && next === "k" && hasNamed) {
      const named: RegExpMatchArray | null = source
        .slice(position)
        .match(/^\\k<([A-Za-z_$][A-Za-z0-9_$]*)>/);

      if (named) {
        written += copyOf(byName.get(named[1]!));
        position += named[0].length - 1;
        continue;
      }
    }

    written += character + next;
    position++;
  }

  return written;
}

/*
 * A class that takes a space taking a "+" too, as a query string writes a
 * space (PrefilterReading.plusAsSpace): one written [...] gains it, one
 * written [^...] stops refusing it.
 */
function setWithPlus(node: SetNode): SetNode {
  const takesSpace: boolean = node.set.has(SPACE) !== node.negate;
  const takesPlus: boolean = node.set.has(PLUS) !== node.negate;

  if (!takesSpace || takesPlus) {
    return node;
  }

  return {
    ...node,
    set: node.negate
      ? node.set.complement().union(CharacterSet.of(PLUS)).complement()
      : node.set.union(CharacterSet.of(PLUS)),
  };
}

/*
 * A pattern's tree with a "+" taken wherever it takes a space: the
 * expression of what it finds in a text as a URL's query string reads it,
 * each "+" between two characters of a value a space (#11199).
 */
function withPlusWhereSpace(node: SyntaxNode): SyntaxNode {
  switch (node.kind) {
    case "Character":
      return node.codeUnit === SPACE
        ? {
            kind: "Set",
            set: CharacterSet.fromCodeUnits([SPACE, PLUS]),
            negate: false,
            ignoreCase: node.ignoreCase,
          }
        : node;
    case "Set":
      return setWithPlus(node);
    case "Group":
      return { ...node, body: withPlusWhereSpace(node.body) };
    case "Repeat":
      return { ...node, body: withPlusWhereSpace(node.body) };
    case "Lookaround":
      return { ...node, body: withPlusWhereSpace(node.body) };
    case "Alternation":
      return { ...node, options: node.options.map(withPlusWhereSpace) };
    case "Sequence":
      return { ...node, items: node.items.map(withPlusWhereSpace) };
    default:
      return node;
  }
}

/*
 * A JavaScript pattern as an RE2 expression that matches at least what the
 * pattern matches, or null when it cannot be written so. Read as a query
 * string reads a text (`reading.plusAsSpace`), it takes a "+" wherever the
 * pattern takes a space.
 */
export function toRe2Prefilter(
  source: string,
  flags: string,
  reading: PrefilterReading = {},
  maxRe2ProgramSize: number = MAX_PREFILTER_RE2_SIZE,
): string | null {
  if (flags.includes("u") || flags.includes("v")) {
    return null;
  }

  const patternFlags: PatternFlags = {
    ignoreCase: flags.includes("i"),
    multiline: flags.includes("m"),
    dotAll: flags.includes("s"),
  };

  try {
    // The engine decides what is a pattern at all, as LinearRegExp does.
    new RegExp(source, flags.replace(/[^gimsy]/g, ""));

    const parsed: SyntaxNode = withEdgeLookaroundsRead(
      parsePattern(expandBackReferences(source), patternFlags).root,
    );
    const root: SyntaxNode = reading.plusAsSpace
      ? withPlusWhereSpace(parsed)
      : parsed;

    // An expression that can match the empty text narrows nothing.
    if (canMatchEmpty(root)) {
      return null;
    }

    const written: string = writeNode(root, patternFlags.ignoreCase);

    if (!written || written.length > MAX_PREFILTER_LENGTH) {
      return null;
    }

    return withinRe2ProgramSize(
      patternFlags.ignoreCase ? `(?i:${written})` : written,
      maxRe2ProgramSize,
    );
  } catch {
    return null;
  }
}

// Where a detector's pattern is written: its own, or the one a project wrote.
function patternOf(
  detector: ScanDetector,
): { source: string; flags: string } | null {
  if ("pattern" in detector && detector.pattern instanceof RegExp) {
    return { source: detector.pattern.source, flags: detector.pattern.flags };
  }

  if ("patternSource" in detector && detector.patternSource) {
    return detector.patternSource;
  }

  return null;
}

/*
 * One detector's expression: the one it says it narrows by, for a pattern
 * written with Unicode classes this cannot write (the u flag), or else its
 * pattern written for RE2. Null when neither can be had. Not the escapes or
 * the digits its readings add: getDataTypePrefilter adds those. Read as a
 * query string reads a text (`reading.plusAsSpace`), its pattern takes a
 * "+" wherever it takes a space; a hand-written expression cannot be read
 * so, and gives the one written for that reading beside it
 * (plusAsSpacePrefilter, #11340), or none.
 */
export function getDetectorPrefilter(
  detector: ScanDetector,
  reading: PrefilterReading = {},
): string | null {
  if (detector.prefilter) {
    return reading.plusAsSpace
      ? detector.plusAsSpacePrefilter || null
      : detector.prefilter;
  }

  const pattern: { source: string; flags: string } | null = patternOf(detector);

  return pattern
    ? toRe2Prefilter(pattern.source, pattern.flags, reading)
    : null;
}

/*
 * One RE2 expression for every detector of a data type - the built-in
 * ones, or the project's own type's - that matches at least what any of
 * them matches: null when the type has none, or one of them cannot be
 * written so, since the search would then miss what that one finds.
 */
export function getDataTypePrefilter(data: {
  dataTypeId: string;
  // The project's own types, compiled (ContentScanOptions.customDetectors).
  customDetectors?: ReadonlyArray<ScanDetector> | undefined;
  // The room RE2 has for the expression's program (MAX_PREFILTER_RE2_SIZE).
  maxRe2ProgramSize?: number | undefined;
}): string | null {
  const builtIn: ReadonlyArray<ScanDetector> = getBuiltInDetectorsOf(
    data.dataTypeId,
  );
  const detectors: ReadonlyArray<ScanDetector> =
    builtIn.length > 0
      ? builtIn
      : (data.customDetectors || []).filter(
          (detector: ScanDetector): boolean => {
            return detector.dataTypeId === data.dataTypeId;
          },
        );

  if (detectors.length === 0) {
    return null;
  }

  const expressions: Array<string> = [];

  for (const detector of detectors) {
    const expression: string | null = getDetectorPrefilter(detector);

    if (!expression) {
      return null;
    }

    if (!expressions.includes(expression)) {
      expressions.push(expression);
    }

    // A value written with "+"s for its spaces, as a query string writes them (#11199).
    if (detector.readsPlusAsSpace) {
      const withPlus: string | null = getDetectorPrefilter(detector, {
        plusAsSpace: true,
      });

      if (!withPlus) {
        return null;
      }

      if (!expressions.includes(withPlus)) {
        expressions.push(withPlus);
      }
    }

    if (
      detector.readsPercentEncoded &&
      !expressions.includes(PERCENT_ESCAPE_PREFILTER)
    ) {
      expressions.push(PERCENT_ESCAPE_PREFILTER);
    }

    if (
      detector.readsDigitsOfEveryScript &&
      !expressions.includes(DIGIT_OF_EVERY_SCRIPT_PREFILTER)
    ) {
      expressions.push(DIGIT_OF_EVERY_SCRIPT_PREFILTER);
    }

    // A number typed wholly in fullwidth, its signs and separators too (#11115).
    if (
      detector.readsFullwidthForms &&
      !expressions.includes(FULLWIDTH_FORM_PREFILTER)
    ) {
      expressions.push(FULLWIDTH_FORM_PREFILTER);
    }

    // A value typed in fullwidth letters, and the words beside one (#11385).
    if (
      detector.readsFullwidthLetters &&
      !expressions.includes(FULLWIDTH_LETTERS_PREFILTER)
    ) {
      expressions.push(FULLWIDTH_LETTERS_PREFILTER);
    }
  }

  const combined: string =
    expressions.length === 1
      ? expressions[0]!
      : expressions
          .map((expression: string): string => {
            return `(?:${expression})`;
          })
          .join("|");

  // Each detector's expression has room for its program; all of them together may not.
  return combined.length <= MAX_PREFILTER_LENGTH
    ? withinRe2ProgramSize(combined, data.maxRe2ProgramSize)
    : null;
}
