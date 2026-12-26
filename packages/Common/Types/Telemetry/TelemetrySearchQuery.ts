import EndsWith from "../BaseDatabase/EndsWith";
import EqualTo from "../BaseDatabase/EqualTo";
import GreaterThan from "../BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "../BaseDatabase/GreaterThanOrEqual";
import Includes from "../BaseDatabase/Includes";
import IncludesNone from "../BaseDatabase/IncludesNone";
import IsNull from "../BaseDatabase/IsNull";
import LessThan from "../BaseDatabase/LessThan";
import LessThanOrEqual from "../BaseDatabase/LessThanOrEqual";
import NotContains from "../BaseDatabase/NotContains";
import NotEqual from "../BaseDatabase/NotEqual";
import NotNull from "../BaseDatabase/NotNull";
import NotWildcard from "../BaseDatabase/NotWildcard";
import Search from "../BaseDatabase/Search";
import StartsWith from "../BaseDatabase/StartsWith";
import Wildcard from "../BaseDatabase/Wildcard";
import {
  escapeWildcards,
  hasWildcard,
  unescapeWildcards,
} from "../BaseDatabase/WildcardPattern";
import ObjectID from "../ObjectID";
import { JSONObject } from "../JSON";
import { readOwnValue } from "../../Utils/LookupTable";

/*
 * The OneUptime telemetry search language — one grammar for logs, traces,
 * metrics, exceptions and every other signal with an attributes map.
 *
 * Before this module each explorer carried its own tokenizer and its own idea
 * of what a value meant: logs stripped `*` and searched for a substring,
 * traces needed a bespoke `~` marker for "contains" and read `*` literally,
 * metrics and exceptions supported nothing but equality. The same keystrokes
 * produced three different queries, and `@platform.team:a*` — the shape every
 * search UI in the industry teaches — matched nothing anywhere.
 *
 *   free text            connection refused     message contains the phrase
 *   "quoted phrase"      "out of memory"        keeps spaces together
 *   field:value          severity:error         a top-level column
 *   @attribute:value     @http.status_code:500  an attributes map entry
 *   -<filter>            -severity:debug        negate any filter
 *
 * and, as the value of either a field or an attribute:
 *
 *   abc                  exact match (case-sensitive, like the stored value)
 *   a*   *a   a*b        glob — `*` is any run of characters
 *   a?c                  glob — `?` is exactly one character
 *   \*                   a literal asterisk (also \? and \\)
 *   *                    the key exists with a non-empty value
 *   ~abc                 contains
 *   !abc                 not equal
 *   >10  >=10  <10  <=10 numeric comparison
 *   (a OR b)   [a, b]    any of these
 *   "a b*"               quotes protect spaces, NOT wildcards
 *
 * Negation composes with all of them: `-@k:a*` is "does not match a*",
 * `-@k:>10` is "<= 10", `-@k:(a OR b)` is "none of these", `-@k:*` is "the
 * key is absent or empty".
 */

export enum SearchTokenType {
  FreeText = "FreeText",
  Field = "Field",
  Attribute = "Attribute",
}

export enum SearchValueOperator {
  Equals = "Equals",
  NotEquals = "NotEquals",
  Contains = "Contains",
  NotContains = "NotContains",
  StartsWith = "StartsWith",
  EndsWith = "EndsWith",
  Wildcard = "Wildcard",
  NotWildcard = "NotWildcard",
  GreaterThan = "GreaterThan",
  GreaterThanOrEqual = "GreaterThanOrEqual",
  LessThan = "LessThan",
  LessThanOrEqual = "LessThanOrEqual",
  In = "In",
  NotIn = "NotIn",
  Exists = "Exists",
  NotExists = "NotExists",
}

export interface SearchValuePredicate {
  operator: SearchValueOperator;
  /**
   * The single literal this predicate compares against. For a glob it is the
   * glob as typed (escapes intact) so it can be re-rendered; for everything
   * else the escapes are already resolved. Empty for Exists / NotExists.
   */
  value: string;
  /** Populated for In / NotIn only. */
  values: Array<string>;
}

export interface SearchToken {
  type: SearchTokenType;
  /** Field name or attribute key, with the user's casing preserved. */
  key: string;
  predicate: SearchValuePredicate;
  negated: boolean;
  /** The token exactly as typed, so a search string can be rebuilt. */
  raw: string;
}

export interface ParseSearchQueryOptions {
  /**
   * Field names this surface understands, lowercased. A `name: value` token
   * (a space after the colon) is only glued back together for one of these or
   * for an `@attribute`, so ordinary prose like "note: check this" stays free
   * text rather than becoming a filter on a field called "note".
   */
  knownFieldKeys?: Set<string> | undefined;
  /**
   * Map a user-facing field name to the column it filters, e.g.
   * `severity → severityText`. Looked up case-insensitively. Attribute keys
   * are never aliased.
   */
  fieldAliases?: Record<string, string> | undefined;
}

const BOOLEAN_KEYWORDS: Set<string> = new Set(["AND", "OR", "NOT"]);

// One character of white space, as \s reads it.
const LIST_WHITE_SPACE_REGEX: RegExp = /\s/;

const NUMERIC_REGEX: RegExp = /^-?\d+(\.\d+)?$/;

const WHITESPACE_REGEX: RegExp = /\s/;

/*
 * What a literal value escapes wherever it appears, in one pass: the escape
 * character itself, the two wildcards, and the quote - the tokenizer toggles
 * on any quote, so an unescaped one mid-value would swallow the following
 * space and silently merge two tokens. Escaping the backslash in the same
 * pass is what keeps every other escape meaning what it says: a value that
 * ends in "\" would otherwise escape the quote that closes it.
 */
const LITERAL_SYNTAX_CHARACTER_REGEX: RegExp = /[\\*?"]/g;

// What a glob's text holds besides its own escapes and wildcards.
const BACKSLASH: string = "\\";
const QUOTE: string = '"';

/*
 * `~ ! > <` are operators ONLY as the first character of a value, and a
 * bracket pair only when it wraps the whole value. Escaping them everywhere
 * would be safe but noisy — a service name like `svc~canary` would round-trip
 * through a shared URL as `svc\~canary`, which is what the reader sees.
 */
const LEADING_OPERATOR_REGEX: RegExp = /^([-~!<>])/;

/*
 * The characters a "." of a regular expression does not match. A value with
 * one of them was never read as wrapped in a bracket pair, and still is not.
 */
const LINE_TERMINATORS: ReadonlyArray<string> = [
  "\n",
  "\r",
  String.fromCharCode(0x2028),
  String.fromCharCode(0x2029),
];

/*
 * What a bare (unprefixed) key has to look like before `key:value` is read as
 * a filter rather than as prose. Without it every colon in a message became a
 * filter on an invented field that matched nothing: `12:30` filtered a field
 * called "12", and `https://example.com` one called "https". An explicit
 * `@key:` bypasses this — the user has said what they mean.
 */
const BARE_FIELD_KEY_REGEX: RegExp = /^[A-Za-z_][A-Za-z0-9._\-/]*$/;

/** A `//` after the colon is a URL scheme, never a filter value. */
const URL_SCHEME_VALUE_REGEX: RegExp = /^\/\//;

type StripQuotesFunction = (value: string) => string;

/** Remove one layer of surrounding double quotes, if present. */
export const stripQuotes: StripQuotesFunction = (value: string): string => {
  if (value.length >= 2 && value.startsWith('"') && value.endsWith('"')) {
    return value.slice(1, -1);
  }

  return value;
};

type TokenizeSearchQueryFunction = (
  raw: string,
  options?: ParseSearchQueryOptions | undefined,
) => Array<string>;

/**
 * Split a search string into raw tokens.
 *
 * A character scanner rather than a regex, because the three things that have
 * to survive splitting all nest: double quotes (`name:"SELECT wp_options"`),
 * bracketed value lists (`@k:(a OR b)`), and backslash escapes (`@k:a\ b`).
 * The regex tokenizers this replaces each handled one of the three and
 * silently mangled the others.
 */
export const tokenizeSearchQuery: TokenizeSearchQueryFunction = (
  raw: string,
  options?: ParseSearchQueryOptions | undefined,
): Array<string> => {
  const tokens: Array<string> = [];
  let current: string = "";
  let inQuotes: boolean = false;
  let depth: number = 0;

  type IsAwaitingValueFunction = () => boolean;

  /*
   * True when `current` is a field prefix still waiting for its value —
   * `severity:` or `@http.method:`. Only then does a space get absorbed
   * instead of ending the token, which is what makes `name: POST` and
   * `@k: "a b"` work without turning every colon in prose into a filter.
   */
  const isAwaitingValue: IsAwaitingValueFunction = (): boolean => {
    if (!current.endsWith(":")) {
      return false;
    }

    const prefix: string = current.slice(0, -1).replace(/^-/, "");

    if (prefix.startsWith("@")) {
      return prefix.length > 1;
    }

    return Boolean(options?.knownFieldKeys?.has(prefix.toLowerCase()));
  };

  for (let index: number = 0; index < raw.length; index++) {
    const character: string = raw[index]!;

    if (character === "\\") {
      // Escapes are preserved verbatim; the value grammar resolves them.
      current += character;

      if (index + 1 < raw.length) {
        current += raw[index + 1]!;
        index++;
      }

      continue;
    }

    if (character === '"') {
      inQuotes = !inQuotes;
      current += character;
      continue;
    }

    if (!inQuotes && (character === "(" || character === "[")) {
      depth++;
      current += character;
      continue;
    }

    if (!inQuotes && (character === ")" || character === "]")) {
      depth = Math.max(0, depth - 1);
      current += character;
      continue;
    }

    if (character === " " && !inQuotes && depth === 0) {
      if (isAwaitingValue()) {
        // Absorb the space: the next word is this field's value.
        continue;
      }

      if (current.length > 0) {
        tokens.push(current);
        current = "";
      }

      continue;
    }

    current += character;
  }

  if (current.length > 0) {
    tokens.push(current);
  }

  return tokens;
};

type ParseSearchValueFunction = (
  rawValue: string,
  negated?: boolean | undefined,
) => SearchValuePredicate;

type NegateOperatorFunction = (
  operator: SearchValueOperator,
) => SearchValueOperator;

/*
 * Every operator has an exact opposite, so `-` composes with all of them
 * instead of being silently dropped on the ones the old log parser could not
 * express (its `-@k:a*` produced a POSITIVE contains — the complement of what
 * was asked for).
 */
const negateOperator: NegateOperatorFunction = (
  operator: SearchValueOperator,
): SearchValueOperator => {
  switch (operator) {
    case SearchValueOperator.Equals:
      return SearchValueOperator.NotEquals;
    case SearchValueOperator.NotEquals:
      return SearchValueOperator.Equals;
    case SearchValueOperator.Contains:
      return SearchValueOperator.NotContains;
    case SearchValueOperator.NotContains:
      return SearchValueOperator.Contains;
    case SearchValueOperator.Wildcard:
      return SearchValueOperator.NotWildcard;
    case SearchValueOperator.NotWildcard:
      return SearchValueOperator.Wildcard;
    case SearchValueOperator.In:
      return SearchValueOperator.NotIn;
    case SearchValueOperator.NotIn:
      return SearchValueOperator.In;
    case SearchValueOperator.Exists:
      return SearchValueOperator.NotExists;
    case SearchValueOperator.NotExists:
      return SearchValueOperator.Exists;
    case SearchValueOperator.GreaterThan:
      return SearchValueOperator.LessThanOrEqual;
    case SearchValueOperator.GreaterThanOrEqual:
      return SearchValueOperator.LessThan;
    case SearchValueOperator.LessThan:
      return SearchValueOperator.GreaterThanOrEqual;
    case SearchValueOperator.LessThanOrEqual:
      return SearchValueOperator.GreaterThan;
    case SearchValueOperator.StartsWith:
    case SearchValueOperator.EndsWith:
    default:
      /*
       * StartsWith / EndsWith are never produced by the parser (a glob covers
       * both); they exist so a caller can hand-build a predicate. Negating one
       * is expressed as the equivalent negated glob by the caller.
       */
      return operator;
  }
};

type SplitOnListSeparatorsFunction = (inner: string) => Array<string>;

/*
 * The list's text cut at each separator - a ",", or white space, "OR" in any
 * case and white space - as inner.split(/\s+OR\s+|,/i) cut it, reading each
 * run of white space once. (That pattern was tried again from every place in
 * a run of white space that "OR" does not follow, each try reading on to the
 * end of the run: a long run took time that grew with the square of its
 * length.)
 */
export const splitOnListSeparators: SplitOnListSeparatorsFunction = (
  inner: string,
): Array<string> => {
  const isWhiteSpace: (index: number) => boolean = (index: number): boolean => {
    return index < inner.length && LIST_WHITE_SPACE_REGEX.test(inner[index]!);
  };

  const entries: Array<string> = [];
  let entryStart: number = 0;
  let index: number = 0;

  while (index < inner.length) {
    if (inner[index] === ",") {
      entries.push(inner.slice(entryStart, index));
      index++;
      entryStart = index;
      continue;
    }

    if (!isWhiteSpace(index)) {
      index++;
      continue;
    }

    let runEnd: number = index;

    while (isWhiteSpace(runEnd)) {
      runEnd++;
    }

    const isOr: boolean =
      (inner[runEnd] === "O" || inner[runEnd] === "o") &&
      (inner[runEnd + 1] === "R" || inner[runEnd + 1] === "r") &&
      isWhiteSpace(runEnd + 2);

    if (!isOr) {
      index = runEnd;
      continue;
    }

    let separatorEnd: number = runEnd + 2;

    while (isWhiteSpace(separatorEnd)) {
      separatorEnd++;
    }

    entries.push(inner.slice(entryStart, index));
    index = separatorEnd;
    entryStart = index;
  }

  entries.push(inner.slice(entryStart));

  return entries;
};

type SplitListFunction = (inner: string) => Array<string>;

/*
 * Split `(a OR b)` / `[a, b]` into its entries, quotes stripped but ESCAPES
 * INTACT — whether an entry is a glob is decided per entry afterwards, so
 * `(a* OR bravo)` keeps the star that makes the first entry a pattern.
 */
const splitList: SplitListFunction = (inner: string): Array<string> => {
  return splitOnListSeparators(inner)
    .map((entry: string) => {
      return stripQuotes(entry.trim());
    })
    .filter((entry: string) => {
      return entry.length > 0;
    });
};

// Whether a value is written as a list: `(a OR b)` or `[a, b]`.
const isBracketedList: (trimmed: string) => boolean = (
  trimmed: string,
): boolean => {
  return (
    trimmed.length >= 2 &&
    ((trimmed.startsWith("(") && trimmed.endsWith(")")) ||
      (trimmed.startsWith("[") && trimmed.endsWith("]")))
  );
};

/**
 * Parse the value half of a `key:value` token into a predicate.
 *
 * This is the single definition of what a typed value means, shared by the
 * search bar, the facet chips and every viewer, so a value cannot mean
 * "contains" in one place and "equals" in another.
 */
export const parseSearchValue: ParseSearchValueFunction = (
  rawValue: string,
  negated?: boolean | undefined,
): SearchValuePredicate => {
  type BuildFunction = (
    operator: SearchValueOperator,
    value: string,
    values?: Array<string> | undefined,
  ) => SearchValuePredicate;

  const build: BuildFunction = (
    operator: SearchValueOperator,
    value: string,
    values?: Array<string> | undefined,
  ): SearchValuePredicate => {
    return {
      operator: negated ? negateOperator(operator) : operator,
      value,
      values: values || [],
    };
  };

  const trimmed: string = rawValue.trim();

  // `@k:*` — the key exists with a non-empty value.
  if (trimmed === "*") {
    return build(SearchValueOperator.Exists, "");
  }

  if (trimmed.startsWith("~")) {
    return build(
      SearchValueOperator.Contains,
      unescapeWildcards(stripQuotes(trimmed.slice(1))),
    );
  }

  if (trimmed.startsWith("!")) {
    return build(
      SearchValueOperator.NotEquals,
      unescapeWildcards(stripQuotes(trimmed.slice(1))),
    );
  }

  if (trimmed.startsWith(">=")) {
    return build(
      SearchValueOperator.GreaterThanOrEqual,
      stripQuotes(trimmed.slice(2)),
    );
  }

  if (trimmed.startsWith("<=")) {
    return build(
      SearchValueOperator.LessThanOrEqual,
      stripQuotes(trimmed.slice(2)),
    );
  }

  if (trimmed.startsWith(">")) {
    return build(
      SearchValueOperator.GreaterThan,
      stripQuotes(trimmed.slice(1)),
    );
  }

  if (trimmed.startsWith("<")) {
    return build(SearchValueOperator.LessThan, stripQuotes(trimmed.slice(1)));
  }

  if (isBracketedList(trimmed)) {
    const entries: Array<string> = splitList(trimmed.slice(1, -1));

    /*
     * An empty list constrains nothing. Falling through to equality on the
     * literal "()" would match no row at all, which reads to the user as
     * "your filter is broken" rather than "you typed nothing".
     */
    if (entries.length === 0) {
      return build(SearchValueOperator.Contains, "");
    }

    /*
     * A list of plain literals compiles to `IN (...)`, which the database can
     * satisfy with a hash lookup. Only a list that actually carries a glob
     * pays for the OR-of-ILIKEs form.
     */
    const anyGlob: boolean = entries.some((entry: string) => {
      return hasWildcard(entry);
    });

    if (anyGlob) {
      return build(SearchValueOperator.Wildcard, entries[0]!, entries);
    }

    const literals: Array<string> = entries.map((entry: string) => {
      return unescapeWildcards(entry);
    });

    if (literals.length === 1) {
      return build(SearchValueOperator.Equals, literals[0]!);
    }

    return build(SearchValueOperator.In, literals[0]!, literals);
  }

  const unquoted: string = stripQuotes(trimmed);

  if (hasWildcard(unquoted)) {
    // Keep the escapes: the glob is compiled, and re-rendered, from this.
    return build(SearchValueOperator.Wildcard, unquoted, [unquoted]);
  }

  return build(SearchValueOperator.Equals, unescapeWildcards(unquoted));
};

type ParseSearchQueryFunction = (
  raw: string,
  options?: ParseSearchQueryOptions | undefined,
) => Array<SearchToken>;

/*
 * The column a typed field name is an alias of, looked up lowercased among
 * the aliases' own names only. Every object inherits "constructor",
 * "toString" and "__proto__", so `constructor:x` read the plain table as
 * Object's constructor and handed a function on as the token's key - which
 * broke every search surface that read the key as text. It is a field of
 * that name now, as any other unknown one is.
 */
function getFieldAlias(
  aliases: Readonly<Record<string, string>> | undefined,
  rawKey: string,
): string | undefined {
  const alias: unknown = readOwnValue(aliases, rawKey.toLowerCase());

  return typeof alias === "string" ? alias : undefined;
}

/**
 * Parse a whole search string into tokens.
 *
 * Consecutive free-text words are combined into one phrase token; a field
 * filter between them ends the phrase, so `foo severity:error bar` searches
 * for "foo" and for "bar", never for the phrase "foo bar" that never occurred
 * in any log line.
 */
export const parseSearchQuery: ParseSearchQueryFunction = (
  raw: string,
  options?: ParseSearchQueryOptions | undefined,
): Array<SearchToken> => {
  const trimmed: string = raw.trim();

  if (trimmed.length === 0) {
    return [];
  }

  const rawTokens: Array<string> = tokenizeSearchQuery(trimmed, options);
  const tokens: Array<SearchToken> = [];
  let freeTextParts: Array<string> = [];

  type FlushFreeTextFunction = () => void;

  const flushFreeText: FlushFreeTextFunction = (): void => {
    if (freeTextParts.length === 0) {
      return;
    }

    const combined: string = freeTextParts.join(" ");

    tokens.push({
      type: SearchTokenType.FreeText,
      key: "",
      predicate: {
        operator: SearchValueOperator.Contains,
        value: combined,
        values: [],
      },
      negated: false,
      raw: combined,
    });

    freeTextParts = [];
  };

  for (const rawToken of rawTokens) {
    if (BOOLEAN_KEYWORDS.has(rawToken)) {
      /*
       * Tokens are ANDed. `AND` is therefore a no-op, and a bare `OR` cannot
       * be honoured between two different filters — it is skipped rather than
       * silently reinterpreted. Use `@k:(a OR b)` for an OR over one key.
       */
      continue;
    }

    let working: string = rawToken;
    let negated: boolean = false;

    if (working.startsWith("-") && working.length > 1) {
      negated = true;
      working = working.slice(1);
    }

    const isAttribute: boolean = working.startsWith("@");

    if (isAttribute) {
      working = working.slice(1);
    }

    /*
     * A quoted token is free text even if it contains a colon — quoting is
     * how a user searches for a literal `foo:bar` in a message.
     */
    const colonIndex: number = working.startsWith('"')
      ? -1
      : working.indexOf(":");

    if (colonIndex <= 0) {
      if (isAttribute) {
        // `@key` with no value: a bare mention, not a filter. Ignore it.
        continue;
      }

      freeTextParts.push(unescapeWildcards(stripQuotes(working)));
      continue;
    }

    const rawKey: string = working.slice(0, colonIndex);
    const rawValue: string = working.slice(colonIndex + 1);

    if (rawValue.length === 0) {
      // `severity:` with nothing after it — the user is still typing.
      continue;
    }

    /*
     * Prose that happens to contain a colon stays prose. Only a bare key is
     * held to this; `@12:30` is an explicit instruction and is honoured.
     */
    if (
      !isAttribute &&
      (!BARE_FIELD_KEY_REGEX.test(rawKey) ||
        URL_SCHEME_VALUE_REGEX.test(rawValue))
    ) {
      freeTextParts.push(unescapeWildcards(stripQuotes(rawToken)));
      continue;
    }

    flushFreeText();

    const key: string = isAttribute
      ? rawKey
      : getFieldAlias(options?.fieldAliases, rawKey) || rawKey;

    tokens.push({
      type: isAttribute ? SearchTokenType.Attribute : SearchTokenType.Field,
      key,
      predicate: parseSearchValue(rawValue, negated),
      negated,
      raw: rawToken,
    });
  }

  flushFreeText();

  return tokens;
};

type ParseNumericOrStringFunction = (value: string) => number | string;

const parseNumericOrString: ParseNumericOrStringFunction = (
  value: string,
): number | string => {
  return NUMERIC_REGEX.test(value.trim()) ? Number(value.trim()) : value;
};

export type SearchQueryValue =
  | string
  | EqualTo<string>
  | Search<string>
  | NotEqual<string>
  | NotContains<string>
  | StartsWith<string>
  | EndsWith<string>
  | Wildcard<string>
  | NotWildcard<string>
  | GreaterThan<number | string>
  | GreaterThanOrEqual<number | string>
  | LessThan<number | string>
  | LessThanOrEqual<number | string>
  | Includes
  | IncludesNone
  | IsNull
  | NotNull;

type GlobsOfFunction = (predicate: SearchValuePredicate) => Array<string>;

/** The glob list of a wildcard predicate; a single glob is a list of one. */
const globsOf: GlobsOfFunction = (
  predicate: SearchValuePredicate,
): Array<string> => {
  return predicate.values.length > 0 ? predicate.values : [predicate.value];
};

type PredicateToQueryValueFunction = (
  predicate: SearchValuePredicate,
) => SearchQueryValue;

/**
 * Compile a predicate into the query-operator vocabulary the analytics and
 * Postgres compilers already speak. A bare string is returned for equality so
 * the fast `attributes['k'] = 'v'` map-subscript path is preserved.
 */
export const predicateToQueryValue: PredicateToQueryValueFunction = (
  predicate: SearchValuePredicate,
): SearchQueryValue => {
  switch (predicate.operator) {
    case SearchValueOperator.NotEquals:
      return new NotEqual(predicate.value);
    case SearchValueOperator.Contains:
      return new Search(predicate.value);
    case SearchValueOperator.NotContains:
      return new NotContains(predicate.value);
    case SearchValueOperator.StartsWith:
      return new StartsWith(predicate.value);
    case SearchValueOperator.EndsWith:
      return new EndsWith(predicate.value);
    case SearchValueOperator.Wildcard:
      return new Wildcard(globsOf(predicate));
    case SearchValueOperator.NotWildcard:
      return new NotWildcard(globsOf(predicate));
    case SearchValueOperator.GreaterThan:
      return new GreaterThan(parseNumericOrString(predicate.value));
    case SearchValueOperator.GreaterThanOrEqual:
      return new GreaterThanOrEqual(parseNumericOrString(predicate.value));
    case SearchValueOperator.LessThan:
      return new LessThan(parseNumericOrString(predicate.value));
    case SearchValueOperator.LessThanOrEqual:
      return new LessThanOrEqual(parseNumericOrString(predicate.value));
    case SearchValueOperator.In:
      return new Includes(predicate.values);
    case SearchValueOperator.NotIn:
      return new IncludesNone(predicate.values);
    case SearchValueOperator.Exists:
      return new NotNull();
    case SearchValueOperator.NotExists:
      return new IsNull();
    case SearchValueOperator.Equals:
    default:
      return predicate.value;
  }
};

type PredicateToSerializedValueFunction = (
  predicate: SearchValuePredicate,
) => JSONObject | string;

/**
 * The same compilation, in the `{_type, value}` wire shape the histogram /
 * facet / analytics endpoints accept. Going through one function is what
 * keeps the chart and the table showing the same filter.
 */
export const predicateToSerializedValue: PredicateToSerializedValueFunction = (
  predicate: SearchValuePredicate,
): JSONObject | string => {
  const queryValue: SearchQueryValue = predicateToQueryValue(predicate);

  if (typeof queryValue === "string") {
    return queryValue;
  }

  return queryValue.toJSON();
};

type BuildSearchTokenValueFunction = (literal: string) => string;

/**
 * Render a value that came from the DATA into a search token that means
 * exactly that value.
 *
 * A facet value the user clicked, or an attribute copied off a log row, may
 * legitimately contain `*`, `?`, a space or a quote — a Kubernetes arg like
 * `--foo=*`, a URL pattern `/api/*`. Without escaping, clicking such a value
 * would build a filter that matches far more than the row it came from.
 */
export const buildSearchTokenValue: BuildSearchTokenValueFunction = (
  literal: string,
): string => {
  return asSearchTokenValue(
    literal.replace(LITERAL_SYNTAX_CHARACTER_REGEX, "\\$&"),
  );
};

type BuildSearchContainsValueFunction = (literal: string) => string;

/**
 * Render text that came from the DATA into a search token value that means
 * "contains exactly this text": `~` and the text in quotes, its backslashes
 * and quotes escaped. The grammar reads it back as written (parseSearchValue
 * strips the quotes and resolves the escapes), and a contains match takes
 * `*` and `?` as themselves - so a Hash rule's token, brackets, colon and
 * all, is found inside a longer value ("auth0|[HASHED:...]").
 */
export const buildSearchContainsValue: BuildSearchContainsValueFunction = (
  literal: string,
): string => {
  return `~"${literal.replace(/[\\"]/g, "\\$&")}"`;
};

type BuildSearchTokenGlobFunction = (glob: string) => string;

/**
 * Render a glob - `*` and `?` its wildcards, `\` escaping the character after
 * it, as typed into an attribute filter form - into a search token that means
 * that same glob.
 *
 * The glob's escapes are the grammar's own, so each `\x` pair is kept as
 * written, and `*` and `?` are left alone: they are the point of the glob.
 * What would read differently in a token is escaped: every other quote, and
 * a `\` that ends the glob - a literal backslash there (WildcardPattern),
 * which in a quoted token would escape the closing quote and run the token
 * on into whatever follows it. Then, as for a literal, a leading operator
 * character and a wrapping bracket pair are escaped, and a glob with a space
 * is quoted: quotes protect spaces, not wildcards, so it still matches as a
 * pattern.
 */
export const buildSearchTokenGlob: BuildSearchTokenGlobFunction = (
  glob: string,
): string => {
  let escaped: string = "";

  for (let index: number = 0; index < glob.length; index++) {
    const character: string = glob[index]!;

    if (character === BACKSLASH) {
      const next: string | undefined = glob[index + 1];

      escaped += next === undefined ? BACKSLASH + BACKSLASH : character + next;
      index++;
      continue;
    }

    escaped += character === QUOTE ? BACKSLASH + QUOTE : character;
  }

  return asSearchTokenValue(escaped);
};

type AsSearchTokenValueFunction = (escaped: string) => string;

type WrapsListFunction = (token: string) => boolean;

/*
 * Whether a bracket pair wraps the whole token - "(a OR b)", "[a, b]" - so
 * the value grammar would read it as a list. Read by its two ends, with no
 * pattern over what is between them: a value can be megabytes long.
 */
const wrapsList: WrapsListFunction = (token: string): boolean => {
  if (token.length < 2) {
    return false;
  }

  const first: string = token[0]!;
  const last: string = token[token.length - 1]!;

  return (
    ((first === "(" && last === ")") || (first === "[" && last === "]")) &&
    LINE_TERMINATORS.every((terminator: string): boolean => {
      return token.indexOf(terminator) === -1;
    })
  );
};

interface BracketReading {
  // A "(" or "[" is still open at the token's end.
  leavesOpen: boolean;
  // A ")" or "]" comes with no bracket of the token's own open.
  closesUnopened: boolean;
}

type ReadBracketsFunction = (token: string) => BracketReading;

/*
 * How the tokenizer counts a token's brackets, reading its unquoted text. It
 * counts every unescaped "(" and "[" and every ")" and "]" wherever they
 * are, so that a list's spaces stay in its token. A value that leaves one
 * open ("f(x", ":)(") would take the space after it, and the filters after
 * that, into itself. A ")" or "]" with nothing open is passed over at the
 * top level, but inside a "(a OR b)" list it closes the list.
 */
const readBrackets: ReadBracketsFunction = (token: string): BracketReading => {
  let depth: number = 0;
  let closesUnopened: boolean = false;

  for (let index: number = 0; index < token.length; index++) {
    const character: string = token[index]!;

    if (character === BACKSLASH) {
      index++;
      continue;
    }

    if (character === "(" || character === "[") {
      depth++;
    } else if (character === ")" || character === "]") {
      if (depth === 0) {
        closesUnopened = true;
      } else {
        depth--;
      }
    }
  }

  return { leavesOpen: depth > 0, closesUnopened: closesUnopened };
};

/*
 * A value whose characters are already escaped, as a token: its leading
 * operator character and a bracket pair wrapping it escaped (only there do
 * they mean anything to the value), and quoted wherever the tokenizer would
 * not end the token where the value ends - when it holds whitespace, leaves
 * a bracket open, or ends in a ":" (read as a key still waiting for its
 * value, it would take the next word). Quotes protect all three.
 */
const asSearchTokenValue: AsSearchTokenValueFunction = (
  escaped: string,
): string => {
  let token: string = escaped.replace(LEADING_OPERATOR_REGEX, "\\$1");

  if (wrapsList(token)) {
    token = `${BACKSLASH}${token}`;
  }

  return WHITESPACE_REGEX.test(token) ||
    readBrackets(token).leavesOpen ||
    token.endsWith(":")
    ? `"${token}"`
    : token;
};

type SearchTokenListEntryFunction = (token: string) => string;

/**
 * A token - from {@link buildSearchTokenValue} or
 * {@link buildSearchTokenGlob} - placed as one entry of a `(a OR b)` list.
 *
 * Inside the list the tokenizer is already one bracket deep, so an entry
 * that closes a bracket it never opened - `a)`, or `\(a)`, a value wrapped
 * in brackets whose opening one is escaped - would close the list there, and
 * the rest of the list would be read as other filters. Such an entry is
 * quoted: brackets inside quotes do not count, and the list reads each entry
 * without its quotes. Every other entry is placed as it is.
 */
export const searchTokenListEntry: SearchTokenListEntryFunction = (
  token: string,
): string => {
  if (token.startsWith(QUOTE) || !readBrackets(token).closesUnopened) {
    return token;
  }

  return `${QUOTE}${token}${QUOTE}`;
};

export type SearchTokenComparisonOperator = ">" | ">=" | "<" | "<=";

type BuildSearchTokenComparisonFunction = (
  operator: SearchTokenComparisonOperator,
  literal: string,
) => string | null;

/**
 * Render a comparison - `>`, `>=`, `<` or `<=` and a literal - so that the
 * grammar reads back that operator and exactly that literal: `>-5`.
 *
 * A comparison's value is read as written, quotes taken off but no escape
 * undone (a threshold is a number or a date), so the literal is not
 * escaped. It is quoted where the tokenizer would not end the token where
 * the value ends, or would read it differently: when it holds whitespace,
 * leaves a bracket open or ends in a `:`, and after `>` or `<` when it
 * starts with `=`, which would make the operator `>=` or `<=`. Null for a
 * literal with a `"` or a `\`: neither can be written so that the
 * comparison reads it back.
 */
export const buildSearchTokenComparison: BuildSearchTokenComparisonFunction = (
  operator: SearchTokenComparisonOperator,
  literal: string,
): string | null => {
  if (
    literal.length === 0 ||
    literal.includes(QUOTE) ||
    literal.includes(BACKSLASH)
  ) {
    return null;
  }

  const quoted: boolean =
    WHITESPACE_REGEX.test(literal) ||
    readBrackets(literal).leavesOpen ||
    literal.endsWith(":") ||
    ((operator === ">" || operator === "<") && literal.startsWith("="));

  return `${operator}${quoted ? `${QUOTE}${literal}${QUOTE}` : literal}`;
};

type CompileAttributeChipValuesFunction = (
  values: Array<string>,
) => SearchQueryValue | Array<SearchQueryValue> | undefined;

/**
 * Compile the values of one `attributes.<key>` chip group into a query value.
 *
 * A chip carries the value exactly as the user typed it, so the same grammar
 * that governs the search bar governs the chip — this is what makes
 * `@platform.team:a*` work whether it is submitted as text or applied as a
 * chip, and what stops the two paths compiling to different SQL.
 *
 *  - one value        → that predicate
 *  - several literals → `IN (...)`, which the database resolves by hash
 *  - several globs    → one Wildcard carrying all of them (an OR of ILIKEs)
 *  - anything else    → AND-ed with those and with each other: an operator,
 *                       and a value in brackets, which `(a* OR b*)` is typed
 *                       as and a saved view writes a pattern of its own as
 *                       (queryValueToChipValues)
 */
export const compileAttributeChipValues: CompileAttributeChipValuesFunction = (
  values: Array<string>,
): SearchQueryValue | Array<SearchQueryValue> | undefined => {
  const alternatives: Array<SearchValuePredicate> = [];
  const others: Array<SearchValuePredicate> = [];

  for (const value of values) {
    if (value.length === 0) {
      continue;
    }

    const predicate: SearchValuePredicate = parseSearchValue(value);
    const isAlternative: boolean =
      !isBracketedList(value.trim()) &&
      (predicate.operator === SearchValueOperator.Equals ||
        predicate.operator === SearchValueOperator.Wildcard);

    (isAlternative ? alternatives : others).push(predicate);
  }

  return joinAttributeConditions(
    compileAlternatives(alternatives),
    ...others.map(predicateToQueryValue),
  );
};

type CompileAlternativesFunction = (
  predicates: Array<SearchValuePredicate>,
) => SearchQueryValue | undefined;

// Literals and globs, any one of which a row may hold.
const compileAlternatives: CompileAlternativesFunction = (
  predicates: Array<SearchValuePredicate>,
): SearchQueryValue | undefined => {
  if (predicates.length < 2) {
    return predicates.map(predicateToQueryValue)[0];
  }

  const everyEquals: boolean = predicates.every(
    (predicate: SearchValuePredicate) => {
      return predicate.operator === SearchValueOperator.Equals;
    },
  );

  if (everyEquals) {
    return new Includes(
      predicates.map((predicate: SearchValuePredicate) => {
        return predicate.value;
      }),
    );
  }

  return new Wildcard(
    predicates.flatMap((predicate: SearchValuePredicate) => {
      /*
       * A literal joins the glob list as an inert glob, so an OR that mixes
       * `abc` with `a*` still evaluates as one disjunction.
       */
      return predicate.operator === SearchValueOperator.Wildcard
        ? globsOf(predicate)
        : [escapeWildcards(predicate.value)];
    }),
  );
};

// A condition as a page or a search holds it: a page may pin a number.
type AttributeCondition = SearchQueryValue | number | boolean;

type JoinAttributeConditionsFunction = (
  ...conditions: Array<
    AttributeCondition | Array<AttributeCondition> | undefined
  >
) => SearchQueryValue | Array<SearchQueryValue> | undefined;

/**
 * Every condition on one attribute, as the one value a query holds for it: a
 * row has to meet all of them. `@k:>=500 @k:<=599` is a range, `@k:a* @k:*z`
 * a two-sided pattern, and a chip applies beside what is typed for its
 * attribute.
 *
 * The server reads a list as "all of these" when each of its entries is an
 * operator, and as "any of these" otherwise, so a plain text joins the list
 * as an EqualTo. A condition given twice is one condition, and one that
 * leaves out values which the others rule out already adds nothing.
 */
export const joinAttributeConditions: JoinAttributeConditionsFunction = (
  ...conditions: Array<
    AttributeCondition | Array<AttributeCondition> | undefined
  >
): SearchQueryValue | Array<SearchQueryValue> | undefined => {
  const byContent: Map<string, SearchQueryValue> = new Map<
    string,
    SearchQueryValue
  >();

  for (const condition of conditions.flat()) {
    if (condition === undefined) {
      continue;
    }

    const value: SearchQueryValue =
      typeof condition === "object" ? condition : String(condition);
    const content: string = JSON.stringify(asOperator(value));

    if (!byContent.has(content)) {
      byContent.set(content, value);
    }
  }

  const all: Array<SearchQueryValue> = Array.from(byContent.values());
  const needed: Array<SearchQueryValue> = all.filter(
    (condition: SearchQueryValue): boolean => {
      return !isLeftOutAlready(condition, all);
    },
  );

  return needed.length < 2 ? needed[0] : needed.map(asOperator);
};

// A condition as a list of conditions holds it.
const asOperator: (condition: SearchQueryValue) => SearchQueryValue = (
  condition: SearchQueryValue,
): SearchQueryValue => {
  return typeof condition === "string"
    ? new EqualTo<string>(condition)
    : condition;
};

type ConditionValuesFunction = (
  condition: SearchQueryValue,
) => Array<string> | undefined;

// The values a condition keeps, when it names each of them.
const getKeptValues: ConditionValuesFunction = (
  condition: SearchQueryValue,
): Array<string> | undefined => {
  if (typeof condition === "string") {
    return [condition];
  }

  if (condition instanceof EqualTo) {
    return [String(condition.value ?? "")];
  }

  return condition instanceof Includes
    ? condition.values.map(String)
    : undefined;
};

// The values a condition leaves out, when that is all it does.
const getLeftOutValues: ConditionValuesFunction = (
  condition: SearchQueryValue,
): Array<string> | undefined => {
  if (condition instanceof NotEqual) {
    return [String(condition.value ?? "")];
  }

  return condition instanceof IncludesNone
    ? condition.values.map(String)
    : undefined;
};

type IsLeftOutAlreadyFunction = (
  condition: SearchQueryValue,
  others: Array<SearchQueryValue>,
) => boolean;

/*
 * Whether a condition leaves out only values that another one does not keep:
 * beside "k is a", "k is not b" says nothing more.
 */
const isLeftOutAlready: IsLeftOutAlreadyFunction = (
  condition: SearchQueryValue,
  others: Array<SearchQueryValue>,
): boolean => {
  const leftOut: Array<string> | undefined = getLeftOutValues(condition);

  if (!leftOut) {
    return false;
  }

  return others.some((other: SearchQueryValue): boolean => {
    const kept: Array<string> | undefined = getKeptValues(other);

    return (
      kept !== undefined &&
      !kept.some((value: string): boolean => {
        return leftOut.includes(value);
      })
    );
  });
};

type DescribeSearchValueFunction = (value: string) => string;

/**
 * How a chip value should read to a person: escapes resolved, operator
 * markers kept (`~foo` still says "contains foo").
 */
export const describeSearchValue: DescribeSearchValueFunction = (
  value: string,
): string => {
  const predicate: SearchValuePredicate = parseSearchValue(value);

  switch (predicate.operator) {
    case SearchValueOperator.Equals:
      return predicate.value;
    case SearchValueOperator.Wildcard:
      return globsOf(predicate).join(" OR ");
    case SearchValueOperator.In:
      return predicate.values.join(" OR ");
    case SearchValueOperator.Exists:
      return "any value";
    case SearchValueOperator.NotExists:
      return "no value";
    default:
      return value;
  }
};

type QueryValueToChipValuesFunction = (value: unknown) => Array<string>;

type ComparisonChipFunction = (
  operator: SearchTokenComparisonOperator,
  value: unknown,
) => string;

/*
 * A stored comparison as a chip: written as the grammar reads it back
 * (buildSearchTokenComparison), so "=5" after ">" stays "greater than =5"
 * instead of reading as ">=". A value that has no such spelling - one with
 * a quote or a backslash - is written as it always was.
 */
const comparisonChip: ComparisonChipFunction = (
  operator: SearchTokenComparisonOperator,
  value: unknown,
): string => {
  const literal: string = String(value ?? "");

  return (
    buildSearchTokenComparison(operator, literal) || `${operator}${literal}`
  );
};

// Whether a condition keeps the values or patterns that it names.
const keepsValuesOrPatterns: (condition: unknown) => boolean = (
  condition: unknown,
): boolean => {
  return (
    condition instanceof EqualTo ||
    condition instanceof Includes ||
    condition instanceof Wildcard ||
    condition instanceof StartsWith ||
    condition instanceof EndsWith
  );
};

/*
 * A condition's chips as one, in brackets. One of them that holds what
 * separates the entries of a list has no such spelling: they stay as they are.
 */
const asOneChip: (chips: Array<string>) => Array<string> = (
  chips: Array<string>,
): Array<string> => {
  const isListable: boolean =
    chips.length > 0 &&
    chips.every((chip: string): boolean => {
      return splitOnListSeparators(chip).length === 1;
    });

  return isListable ? [`(${chips.join(" OR ")})`] : chips;
};

/**
 * The inverse of {@link compileAttributeChipValues}: turn a stored attribute
 * predicate back into the chip values that would produce it.
 *
 * A saved view stores the compiled query, not the chips, so without this an
 * attribute filter comes back applied but invisible — and the next chip edit,
 * which recompiles the query from the chips it can see, silently drops it.
 */
export const queryValueToChipValues: QueryValueToChipValuesFunction = (
  value: unknown,
): Array<string> => {
  if (value === null || value === undefined) {
    return [];
  }

  if (Array.isArray(value)) {
    /*
     * A row has to meet every condition of the list, and may hold any one of
     * the plain chips of a key: two conditions that keep values or patterns
     * (`@k:a* @k:*z`) are a bracketed chip each, which keeps them two.
     */
    const isOneOfSeveral: boolean =
      value.filter(keepsValuesOrPatterns).length > 1;

    return value.flatMap((entry: unknown) => {
      const chips: Array<string> = queryValueToChipValues(entry);

      return isOneOfSeveral && keepsValuesOrPatterns(entry)
        ? asOneChip(chips)
        : chips;
    });
  }

  if (typeof value === "string") {
    return value.length > 0 ? [buildSearchTokenValue(value)] : [];
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return [String(value)];
  }

  // A plain value beside another condition (joinAttributeConditions).
  if (value instanceof EqualTo) {
    return queryValueToChipValues(value.value);
  }

  if (value instanceof Wildcard || value instanceof NotWildcard) {
    const prefix: string = value instanceof NotWildcard ? "-" : "";

    return value.values.map((glob: string) => {
      return `${prefix}${glob}`;
    });
  }

  if (value instanceof Includes) {
    return value.values.map((entry: string | number | ObjectID) => {
      return buildSearchTokenValue(entry.toString());
    });
  }

  if (value instanceof IncludesNone) {
    return [
      `-(${value.values
        .map((entry: string | number | ObjectID) => {
          return buildSearchTokenValue(entry.toString());
        })
        .join(" OR ")})`,
    ];
  }

  if (value instanceof NotNull) {
    return ["*"];
  }

  if (value instanceof IsNull) {
    return ["-*"];
  }

  if (value instanceof Search) {
    return [`~${value.toString()}`];
  }

  if (value instanceof NotContains) {
    return [`-~${value.toString()}`];
  }

  if (value instanceof StartsWith) {
    return [`${escapeWildcards(value.toString())}*`];
  }

  if (value instanceof EndsWith) {
    return [`*${escapeWildcards(value.toString())}`];
  }

  if (value instanceof NotEqual) {
    return [`!${String(value.value ?? "")}`];
  }

  if (value instanceof GreaterThanOrEqual) {
    return [comparisonChip(">=", value.value)];
  }

  if (value instanceof GreaterThan) {
    return [comparisonChip(">", value.value)];
  }

  if (value instanceof LessThanOrEqual) {
    return [comparisonChip("<=", value.value)];
  }

  if (value instanceof LessThan) {
    return [comparisonChip("<", value.value)];
  }

  /*
   * An operator with no chip rendering would come back as "[object Object]"
   * on a chip. Returning nothing leaves the filter applied but unchipped,
   * which is the lesser of the two evils and matches how the viewer already
   * treats a base-query filter it cannot edit.
   */
  return [];
};
