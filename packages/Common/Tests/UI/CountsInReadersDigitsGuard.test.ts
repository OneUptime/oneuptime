// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../ForeignHiddenRuleGuard";

/*
 * A COUNT OR A PERCENTAGE ON ITS OWN IS WRITTEN IN THE READER'S DIGITS.
 *
 * Under a Persian list the footer said "۱ تا ۱۰ از ۴۳" and offered 10, 25 or
 * 50 rows a page beside it (#22216). A count in a chip, a tile or a cell was
 * the same: React writes a number it is handed in Latin digits, whatever the
 * page's language.
 *
 * This reads every frontend's source through the TypeScript AST and finds
 *
 *   - a count an element holds by itself: {devices.length}, {props.count},
 *     {row.total || 0}, +{owners.length - 3}. A length, a size, and any value
 *     whose name ends in "count" or "total" is a count;
 *   - the other half of such a count: {formatNumber(done)} / {MAX_STEPS};
 *   - a percentage put together by hand, {share}%, whose sign is not the
 *     language's either: German writes "45 %", Persian "۴۵٪". A sentence is
 *     handed one with percentInSentence, never `${share}%` (#22160);
 *   - a choice whose name is a number made text: { value: limit, label:
 *     String(limit) }.
 *
 * Each is to be written by a format function: formatReaderNumber or
 * formatReaderFigure (Types/DateLanguage), translator.formatNumber, or a
 * page's own built on them. A value called a count that is text already,
 * written for the reader by whoever made it, stands in WRITTEN_ALREADY with
 * who that is. Two counts joined in a sentence are
 * CountPairsInReadersDigitsGuard's.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const COUNT_NAME: RegExp = /^(length|size)$|count$|total$/i;

const FORMAT_FUNCTION: RegExp = /^format[A-Z]\w*$/;

// The helpers that name a choice by the text they are handed second.
const CHOICE_FUNCTION: RegExp = /^get\w*DropdownOption$/;

const WHITESPACE_RUN: RegExp = /\s+/g;

const PERCENT_SIGN_NEXT: RegExp = /^\s*%/;

const SLASH_ALONE: RegExp = /^\s*\/\s*$/;

/*
 * Values called a count that are text, written for the reader where they are
 * made. Keyed by "<file> <the value>".
 */
const WRITTEN_ALREADY: Record<string, string> = {
  "packages/Common/UI/Components/TelemetryViewer/components/TelemetryFacetValueRow.tsx exactCount":
    "the count in full, written by formatExactFacetCount",
  "packages/App/FeatureSet/Dashboard/src/Components/Cloud/Reports/CloudCostReportPreview.tsx text.total":
    "an amount of money, written by the report's words",
  "packages/App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTableHeader.tsx props.rowCount":
    '"12 rows", written by each table with translatePlural',
  "packages/App/FeatureSet/Dashboard/src/Components/Inventory/InventoryRelationships.tsx total":
    "written by formatConnectionTotal",
  "packages/App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOpenWorkCard.tsx count":
    "the element that holds the count, written with formatNumber",
  "packages/App/FeatureSet/Dashboard/src/Components/ResourceTopology/ResourceTopologyNodes.tsx words.count":
    "written by getTopologyHeadingWords, which measures it too",
  "packages/App/FeatureSet/Dashboard/src/Components/SecurityOverview/RankedBars.tsx count":
    "the element that holds the count, written with formatNumber",
  "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/Index.tsx count":
    "the element that holds the count, written with formatNumber",
};

interface CountSite {
  file: string;
  line: number;
  written: string;
}

interface CountSites {
  // A count drawn, or a choice named, as the number is.
  bare: Array<CountSite>;
  // What a format function writes.
  formattedCount: number;
}

const unwrap: (expression: ts.Expression) => ts.Expression = (
  expression: ts.Expression,
): ts.Expression => {
  let inner: ts.Expression = expression;

  while (
    ts.isParenthesizedExpression(inner) ||
    ts.isAsExpression(inner) ||
    ts.isNonNullExpression(inner)
  ) {
    inner = inner.expression;
  }

  return inner;
};

const nameOf: (expression: ts.Expression) => string = (
  expression: ts.Expression,
): string => {
  if (ts.isIdentifier(expression)) {
    return expression.text;
  }

  if (ts.isPropertyAccessExpression(expression)) {
    return expression.name.text;
  }

  return "";
};

// The counts an expression draws: either side of a condition, or of a fallback.
const listBareCounts: (expression: ts.Expression) => Array<ts.Expression> = (
  expression: ts.Expression,
): Array<ts.Expression> => {
  const node: ts.Expression = unwrap(expression);

  if (ts.isConditionalExpression(node)) {
    return [
      ...listBareCounts(node.whenTrue),
      ...listBareCounts(node.whenFalse),
    ];
  }

  if (ts.isBinaryExpression(node)) {
    switch (node.operatorToken.kind) {
      case ts.SyntaxKind.AmpersandAmpersandToken:
        return listBareCounts(node.right);
      case ts.SyntaxKind.BarBarToken:
      case ts.SyntaxKind.QuestionQuestionToken:
      case ts.SyntaxKind.PlusToken:
      case ts.SyntaxKind.MinusToken:
        return [...listBareCounts(node.left), ...listBareCounts(node.right)];
      default:
        return [];
    }
  }

  return COUNT_NAME.test(nameOf(node)) ? [node] : [];
};

const isFormatted: (expression: ts.Expression) => boolean = (
  expression: ts.Expression,
): boolean => {
  const node: ts.Expression = unwrap(expression);

  return (
    ts.isCallExpression(node) && FORMAT_FUNCTION.test(nameOf(node.expression))
  );
};

// What an element holds side by side, its line breaks and {" "} left out.
const listDrawnParts: (
  children: ReadonlyArray<ts.JsxChild>,
) => Array<ts.JsxChild> = (
  children: ReadonlyArray<ts.JsxChild>,
): Array<ts.JsxChild> => {
  return children.filter((child: ts.JsxChild): boolean => {
    if (ts.isJsxText(child)) {
      return child.text.trim() !== "";
    }

    return !(
      ts.isJsxExpression(child) &&
      (!child.expression ||
        (ts.isStringLiteral(child.expression) &&
          child.expression.text.trim() === ""))
    );
  });
};

// The functions that put values into a translated sentence.
const SENTENCE_FUNCTION: RegExp = /^translate(Template|Plural)$/;

/*
 * `${share}%` as a value of a sentence: a property of the object that
 * translateTemplate, translatePlural or a translated element's `values` takes.
 */
const isPercentHandedToSentence: (node: ts.PropertyAssignment) => boolean = (
  node: ts.PropertyAssignment,
): boolean => {
  const value: ts.Expression = unwrap(node.initializer);

  if (
    !ts.isTemplateExpression(value) ||
    value.templateSpans[value.templateSpans.length - 1]?.literal.text !== "%"
  ) {
    return false;
  }

  const taker: ts.Node = node.parent.parent;

  return (
    (ts.isCallExpression(taker) &&
      SENTENCE_FUNCTION.test(nameOf(taker.expression))) ||
    (ts.isJsxExpression(taker) &&
      ts.isJsxAttribute(taker.parent) &&
      taker.parent.name.getText() === "values")
  );
};

// The figures beside a "%" or a "/" that are not written for the reader.
const listHalfWrittenFigures: (
  children: ReadonlyArray<ts.JsxChild>,
) => Array<ts.Expression> = (
  children: ReadonlyArray<ts.JsxChild>,
): Array<ts.Expression> => {
  const parts: Array<ts.JsxChild> = listDrawnParts(children);
  const found: Array<ts.Expression> = [];

  const drawnAt: (index: number) => ts.Expression | undefined = (
    index: number,
  ): ts.Expression | undefined => {
    const part: ts.JsxChild | undefined = parts[index];

    return part && ts.isJsxExpression(part) ? part.expression : undefined;
  };

  parts.forEach((part: ts.JsxChild, index: number): void => {
    const before: ts.Expression | undefined = drawnAt(index - 1);

    if (!ts.isJsxText(part) || !before) {
      return;
    }

    if (PERCENT_SIGN_NEXT.test(part.text)) {
      found.push(before);
      return;
    }

    const after: ts.Expression | undefined = drawnAt(index + 1);

    if (
      after &&
      SLASH_ALONE.test(part.text) &&
      isFormatted(before) !== isFormatted(after)
    ) {
      found.push(isFormatted(before) ? after : before);
    }
  });

  return found;
};

// String(limit): a number made text, where a record's field is text already.
const isNumberMadeText: (expression: ts.Expression) => boolean = (
  expression: ts.Expression,
): boolean => {
  const node: ts.Expression = unwrap(expression);
  const made: ts.Expression | undefined = ts.isCallExpression(node)
    ? node.arguments[0]
    : undefined;

  return (
    ts.isCallExpression(node) &&
    nameOf(node.expression) === "String" &&
    made !== undefined &&
    ts.isIdentifier(unwrap(made))
  );
};

const findCountSites: (fileName: string, text: string) => CountSites = (
  fileName: string,
  text: string,
): CountSites => {
  const source: ts.SourceFile = ts.createSourceFile(
    fileName,
    text,
    ts.ScriptTarget.Latest,
    true,
    fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const sites: CountSites = { bare: [], formattedCount: 0 };

  const add: (expression: ts.Expression) => void = (
    expression: ts.Expression,
  ): void => {
    sites.bare.push({
      file: fileName,
      line:
        source.getLineAndCharacterOfPosition(expression.getStart(source)).line +
        1,
      written: expression.getText(source).replace(WHITESPACE_RUN, " "),
    });
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isJsxExpression(node) &&
      node.expression &&
      !ts.isJsxAttribute(node.parent)
    ) {
      listBareCounts(node.expression).forEach(add);

      if (isFormatted(node.expression)) {
        sites.formattedCount++;
      }
    }

    if (ts.isJsxElement(node) || ts.isJsxFragment(node)) {
      listHalfWrittenFigures(node.children).forEach(add);
    }

    if (
      ts.isPropertyAssignment(node) &&
      node.name.getText(source) === "label" &&
      isNumberMadeText(node.initializer)
    ) {
      add(node.initializer);
    }

    if (ts.isPropertyAssignment(node) && isPercentHandedToSentence(node)) {
      add(node.initializer);
    }

    if (
      ts.isCallExpression(node) &&
      CHOICE_FUNCTION.test(nameOf(node.expression))
    ) {
      node.arguments.slice(1).filter(isNumberMadeText).forEach(add);
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return sites;
};

const SITES: Array<CountSites> = listScanRoots(REPOSITORY_ROOT).flatMap(
  (root: string): Array<CountSites> => {
    return listSourceFiles(root).map((file: string): CountSites => {
      return findCountSites(
        toRelativePath(REPOSITORY_ROOT, file),
        fs.readFileSync(file, "utf8"),
      );
    });
  },
);

const BARE_COUNTS: Array<CountSite> = SITES.flatMap(
  (sites: CountSites): Array<CountSite> => {
    return sites.bare;
  },
);

const keyOf: (site: CountSite) => string = (site: CountSite): string => {
  return `${site.file} ${site.written}`;
};

const bareIn: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return findCountSites("Example.tsx", text).bare.map(
    (site: CountSite): string => {
      return `${site.line}: ${site.written}`;
    },
  );
};

describe("a count or a percentage on its own", () => {
  test("is written in the reader's digits", () => {
    expect(
      BARE_COUNTS.filter((site: CountSite): boolean => {
        return WRITTEN_ALREADY[keyOf(site)] === undefined;
      }).map((site: CountSite): string => {
        return `${site.file}:${site.line} ${site.written}: write it with formatReaderNumber (Types/DateLanguage) or translator.formatNumber, a percentage with formatReaderFigure, one in a sentence with percentInSentence (SentenceDigits)`;
      }),
    ).toEqual([]);
  });

  test("is one of many the scan reads", () => {
    const formattedCount: number = SITES.reduce(
      (sum: number, sites: CountSites): number => {
        return sum + sites.formattedCount;
      },
      0,
    );

    expect(formattedCount).toBeGreaterThan(100);
  });

  test("and every value listed as written already is still there", () => {
    const keys: Set<string> = new Set<string>(BARE_COUNTS.map(keyOf));

    expect(
      Object.keys(WRITTEN_ALREADY).filter((key: string): boolean => {
        return !keys.has(key);
      }),
    ).toEqual([]);
  });
});

describe("the scan", () => {
  test("finds a count an element draws as it is", () => {
    expect(
      bareIn(
        [
          "const a = <b>{devices.length}</b>;",
          "const b = <b>{props.count}</b>;",
          "const c = <b>{row.runCount || 0}</b>;",
          "const d = <b>+{owners.length - 3}</b>;",
          "const e = <b>{isLoading ? <i /> : (snapshot?.total ?? 0)}</b>;",
          "const f = <b>{isOpen && keys.size}</b>;",
          "const g = <>{subtotal!}</>;",
        ].join("\n"),
      ),
    ).toEqual([
      "1: devices.length",
      "2: props.count",
      "3: row.runCount",
      "4: owners.length",
      "5: snapshot?.total",
      "6: keys.size",
      "7: subtotal",
    ]);
  });

  test("finds a percentage put together by hand", () => {
    expect(
      bareIn(
        [
          "const a = <b>{share}%</b>;",
          "const b = <b>({translator.formatNumber(used)}%)</b>;",
          "const c = <b>{share.toFixed(1)}% of {name}</b>;",
        ].join("\n"),
      ),
    ).toEqual([
      "1: share",
      "2: translator.formatNumber(used)",
      "3: share.toFixed(1)",
    ]);
  });

  test("finds a percentage put together by hand for a sentence", () => {
    expect(
      bareIn(
        [
          "const a = translator.translateTemplate(LEFT, { share: `${share}%` });",
          "const b = translator.translatePlural(DISKS, 2, { used: `${formatNumber(used)}%` });",
          "const c = <Sentence values={{ share: `${share}%` }} />;",
          "const d = <i style={{ width: `${share}%` }} />;",
          "const e = translator.translateTemplate(LEFT, { share: percentInSentence(share) });",
        ].join("\n"),
      ),
    ).toEqual([
      "1: `${share}%`",
      "2: `${formatNumber(used)}%`",
      "3: `${share}%`",
    ]);
  });

  test("finds the half of a pair that is left", () => {
    expect(
      bareIn(
        [
          "const a = <b>{formatReaderNumber(done)} / {MAX_STEPS}</b>;",
          "const b = <b>{done} /{' '}\n{formatReaderNumber(steps)}</b>;",
        ].join("\n"),
      ),
    ).toEqual(["1: MAX_STEPS", "2: done"]);
  });

  test("finds a choice named by a number", () => {
    expect(
      bareIn(
        [
          "const a = LIMITS.map((limit) => ({ value: limit, label: String(limit) }));",
          "const b = SIZES.map((size) => getNamedDropdownOption(size, String(size)));",
        ].join("\n"),
      ),
    ).toEqual(["1: String(limit)", "2: String(size)"]);
  });

  test("leaves alone what a format function writes, what is no count and what is no text", () => {
    expect(
      bareIn(
        [
          "const a = <b>{formatReaderNumber(devices.length)}</b>;",
          "const b = <b>{translator.formatNumber(props.count)}</b>;",
          "const c = <b>{incident.number}</b>;",
          "const d = <b>{country}</b>;",
          "const e = <Badge count={devices.length} />;",
          "const f = <b>{devices.length > 0 && <Icon />}</b>;",
          "const g = { label: String(host.osType) };",
          "const h = getNamedDropdownOption(String(limit), formatReaderNumber(limit));",
          "const i = <b>{formatReaderFigure(share, { decimals: 0, isPercent: true })}</b>;",
          "const j = <b>{namespace}/{name}</b>;",
          "const k = <b>{formatReaderNumber(done)} / {formatReaderNumber(steps)}</b>;",
        ].join("\n"),
      ),
    ).toEqual([]);
  });
});
