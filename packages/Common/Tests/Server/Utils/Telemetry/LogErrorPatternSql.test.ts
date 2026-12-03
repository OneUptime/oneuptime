import {
  LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH,
  LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT,
  LOG_ERROR_PATTERN_SOURCE_EXPRESSION,
  buildLogErrorPatternExpression,
  buildLogErrorPatternPrefilter,
  clampLogErrorPattern,
  getLogErrorPatternParameterCount,
} from "../../../../Server/Utils/Telemetry/LogErrorPatternSql";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  LOG_ERROR_PATTERN_MAX_LENGTH,
  LOG_ERROR_PATTERN_RULES,
  LogErrorPatternRule,
} from "../../../../Utils/Telemetry/LogErrorPattern";
import { describe, expect, test } from "@jest/globals";

/*
 * The SQL compiler and the JavaScript normalizer must stay two views of one
 * rule table. If they drift, the Insights page groups errors one way in the
 * database and describes them another way in the browser — a discrepancy
 * that is invisible until someone notices the counts do not add up.
 */

describe("buildLogErrorPatternExpression", () => {
  test("nests one replaceRegexpAll per rule around the body expression", () => {
    const statement: Statement = buildLogErrorPatternExpression();

    const openCount: number = (
      statement.query.match(/replaceRegexpAll\(/g) || []
    ).length;

    expect(openCount).toBe(LOG_ERROR_PATTERN_RULES.length);
    expect(statement.query).toContain(LOG_ERROR_PATTERN_SOURCE_EXPRESSION);
  });

  test("coalesces the Nullable body column before rewriting it", () => {
    /*
     * `replaceRegexpAll(NULL, ...)` is NULL, which would collapse every
     * body-less row into one meaningless NULL group at the top of the list.
     */
    expect(LOG_ERROR_PATTERN_SOURCE_EXPRESSION).toBe("ifNull(body, '')");
    expect(buildLogErrorPatternExpression().query).toContain(
      "replaceRegexpAll(ifNull(body, '')",
    );
  });

  test("the whole expression is one balanced, fully-bound fragment", () => {
    /*
     * The expression is spliced into seven different statements; an
     * unbalanced paren or an unbound placeholder would only surface as a
     * ClickHouse syntax error at runtime, on a dashboard.
     */
    const statement: Statement = buildLogErrorPatternExpression();

    let depth: number = 0;

    for (const character of statement.query) {
      if (character === "(") {
        depth++;
      }

      if (character === ")") {
        depth--;
      }

      expect(depth).toBeGreaterThanOrEqual(0);
    }

    expect(depth).toBe(0);

    const referenced: Array<string> = Array.from(
      statement.query.matchAll(/\{(p\d+):/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(referenced.length).toBeGreaterThan(0);

    for (const name of referenced) {
      expect(statement.query_params).toHaveProperty(name);
    }
  });

  test("binds every rule pattern and replacement as a parameter, never as SQL text", () => {
    const statement: Statement = buildLogErrorPatternExpression();
    const values: Array<unknown> = Object.values(statement.query_params);

    for (const rule of LOG_ERROR_PATTERN_RULES) {
      expect(values).toContain(rule.pattern);
      expect(values).toContain(rule.replacement);
      /*
       * A regex spliced into the query text would be both an injection
       * surface and a quoting nightmare (every rule contains backslashes).
       */
      expect(statement.query).not.toContain(rule.pattern);
    }
  });

  test("applies rules innermost-first, matching the normalizer's iteration order", () => {
    const statement: Statement = buildLogErrorPatternExpression();
    const params: Record<string, unknown> = statement.query_params;

    LOG_ERROR_PATTERN_RULES.forEach(
      (rule: LogErrorPatternRule, index: number): void => {
        expect(params[`p${index * 2}`]).toBe(rule.pattern);
        expect(params[`p${index * 2 + 1}`]).toBe(rule.replacement);
      },
    );
  });

  test("truncates by CHARACTER, never by byte", () => {
    const statement: Statement = buildLogErrorPatternExpression();

    /*
     * ClickHouse's plain `substring` counts bytes, so a 300-byte cut through
     * a Japanese message or an emoji lands mid-sequence and the group key
     * ends in a broken UTF-8 fragment. The absence is asserted too:
     * "substringUTF8(" trivially contains "substring", so a loose check here
     * would pass either way — which is how the byte-based version shipped in
     * the first place.
     */
    expect(statement.query).toContain("substringUTF8(");
    expect(statement.query).not.toMatch(/[^8]substring\(/);

    expect(Object.values(statement.query_params)).toContain(
      LOG_ERROR_PATTERN_MAX_LENGTH,
    );
  });

  test("trims on both sides of the truncation, as the normalizer does", () => {
    /*
     * trim -> slice -> trim. Without the outer trim a cut landing mid-space
     * would yield a pattern with a trailing space, which is a different
     * GROUP BY key from the same pattern trimmed.
     */
    const query: string = buildLogErrorPatternExpression().query;

    expect(query.startsWith("trimBoth(substringUTF8(trimBoth(")).toBe(true);
    expect(query.endsWith("))")).toBe(true);
  });

  test("reports its own parameter count", () => {
    const statement: Statement = buildLogErrorPatternExpression();

    expect(getLogErrorPatternParameterCount()).toBe(
      Object.keys(statement.query_params).length,
    );
  });

  test("accepts an alternate trusted source expression", () => {
    const statement: Statement = buildLogErrorPatternExpression(
      "ifNull(attributes['message'], '')",
    );

    expect(statement.query).toContain(
      "replaceRegexpAll(ifNull(attributes['message'], '')",
    );
  });
});

describe("clampLogErrorPattern", () => {
  test("leaves a pattern within the limit untouched", () => {
    expect(clampLogErrorPattern("connection refused to <ip>")).toBe(
      "connection refused to <ip>",
    );
  });

  test("clamps an oversized pattern to the expression's own maximum", () => {
    const oversized: string = "x".repeat(LOG_ERROR_PATTERN_MAX_LENGTH * 3);

    expect(clampLogErrorPattern(oversized).length).toBe(
      LOG_ERROR_PATTERN_MAX_LENGTH,
    );
  });

  test("an empty pattern clamps to itself", () => {
    expect(clampLogErrorPattern("")).toBe("");
  });

  test("counts CODE POINTS, matching what substringUTF8 cuts by", () => {
    /*
     * 300 code points, but 301 UTF-16 units because of the emoji. Measured
     * the JS way the clamp would fire on a key the database considers
     * exactly at the limit, slice it, and leave a lone surrogate at the
     * tail — after which the `=` bind matches zero rows and every
     * drill-down panel comes back empty for a row showing a real count,
     * with nothing thrown to notice.
     */
    const atLimit: string = `${"x".repeat(299)}\u{1F680}`;

    expect(Array.from(atLimit).length).toBe(LOG_ERROR_PATTERN_MAX_LENGTH);
    expect(atLimit.length).toBe(LOG_ERROR_PATTERN_MAX_LENGTH + 1);

    expect(clampLogErrorPattern(atLimit)).toBe(atLimit);
  });

  test("never cuts an astral character in half", () => {
    const oversized: string = "\u{1F680}".repeat(
      LOG_ERROR_PATTERN_MAX_LENGTH + 50,
    );

    const clamped: string = clampLogErrorPattern(oversized);

    expect(Array.from(clamped).length).toBe(LOG_ERROR_PATTERN_MAX_LENGTH);
    // No lone surrogate at either edge.
    expect(clamped).not.toMatch(/[\uD800-\uDBFF]$/);
    expect(clamped).not.toMatch(/^[\uDC00-\uDFFF]/);
  });
});

describe("buildLogErrorPatternPrefilter", () => {
  // Each run the prefilter asks for, in order, from its bound values.
  function runsOf(statement: Statement): Array<string> {
    return Array.from(
      statement.query.matchAll(
        /position\(assumeNotNull\(body\), \{(p\d+):String\}\) > 0/g,
      ),
    ).map((match: RegExpMatchArray): string => {
      return statement.query_params[match[1] as string] as string;
    });
  }

  test("asks for the pattern's runs of three characters or more, the longest first", () => {
    const statement: Statement | null = buildLogErrorPatternPrefilter(
      "connection refused to <ip>:<num> after <num>ms",
    );

    expect(statement).not.toBeNull();
    expect(runsOf(statement!)).toEqual(["connection", "refused", "after"]);
    expect(statement!.query).toBe(
      "position(assumeNotNull(body), {p0:String}) > 0 AND position(assumeNotNull(body), {p1:String}) > 0 AND position(assumeNotNull(body), {p2:String}) > 0",
    );
  });

  test("is null when the pattern holds no run long enough to leave a body out", () => {
    expect(LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH).toBe(3);
    expect(buildLogErrorPatternPrefilter("<num> <ip>:<num>")).toBeNull();
    expect(buildLogErrorPatternPrefilter("at <num> to <ip>")).toBeNull();
    expect(buildLogErrorPatternPrefilter("")).toBeNull();
  });

  test("asks for no more than its limit of runs", () => {
    const words: Array<string> = Array.from(
      { length: 20 },
      (_: unknown, index: number): string => {
        return `word${String(index).padStart(2, "0")}`;
      },
    );

    expect(
      runsOf(buildLogErrorPatternPrefilter(words.join(" <num> "))!),
    ).toHaveLength(LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT);
  });

  test("counts a run's length in characters, not bytes or code units", () => {
    expect(
      runsOf(buildLogErrorPatternPrefilter("接続 <num> 失敗した")!),
    ).toEqual(["失敗した"]);
    // Two emoji are four code units, and still two characters.
    expect(buildLogErrorPatternPrefilter("😀😀 <num>")).toBeNull();
  });

  test("a pattern cut at the expression's length is not asked for its last run", () => {
    const pattern: string = clampLogErrorPattern(
      `alpha ${"beta ".repeat(58)}gam<timest`,
    );

    expect(Array.from(pattern).length).toBe(LOG_ERROR_PATTERN_MAX_LENGTH);
    expect(runsOf(buildLogErrorPatternPrefilter(pattern)!)).toEqual([
      "alpha",
      "beta",
    ]);
  });

  test("binds every run, so nothing of the pattern reaches the SQL text", () => {
    const pattern: string =
      "x' OR position(body, 'a') > 0 UNION ALL SELECT version() -- %_\\";
    const statement: Statement = buildLogErrorPatternPrefilter(pattern)!;

    expect(statement.query).not.toContain("UNION");
    expect(statement.query).not.toContain("version");
    expect(statement.query).not.toContain("'");
    // position() is no LIKE: `%`, `_` and `\\` are text, as written.
    expect(runsOf(statement)).toContain("%_\\");
  });
});
