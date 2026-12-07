import { listServerSourceFiles } from "../../../Helpers/ClickhouseAliasScan";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * GUARD: A READ OF ONE OWNER TYPE IS WRITTEN SO idx_service_type CAN SKIP
 * (issue #12641).
 *
 * Seven telemetry tables keep primaryEntityType as
 * LowCardinality(Nullable(String)) with a set skip index over it, and
 * ClickHouse 26.7 cannot read that index for a condition written on the
 * column itself: `primaryEntityType = 'Host'` reads every granule of its
 * range, `assumeNotNull(primaryEntityType) = 'Host'` only those that hold a
 * Host's rows (Utils/Telemetry/PrimaryEntityTypeCondition says how much).
 * Every read wrote the plain comparison, so the index never skipped one.
 *
 * This reads every string and template literal of the server code and fails
 * on `primaryEntityType` compared with `=` or `IN`: write the condition with
 * primaryEntityTypeIs, primaryEntityTypeIsService or
 * primaryEntityTypeIsServiceOrUntyped. `!=` and `NOT IN` are left alone: an
 * index skips little for them. The detector is pinned on SQL written here
 * first, then run over the real tree with checks that it read it.
 */

const SCANNED_ROOTS: ReadonlyArray<string> = [
  "packages/Common/Server",
  "packages/Common/Utils",
  "packages/Common/Types",
  "packages/App/FeatureSet",
  "ee/Server",
];

const FRONTEND_FOLDERS: ReadonlySet<string> = new Set<string>([
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "Accounts",
  "PublicDashboard",
  "Docs",
  "Home",
  "Tests",
]);

/*
 * The files that may still compare the column plainly, and why. A file
 * leaves the list when it no longer does (the list only shrinks).
 */
const ALLOWED: ReadonlyMap<string, string> = new Map<string, string>([
  [
    "packages/Common/Server/Services/MutableMetricService.ts",
    "MutableMetric keeps primaryEntityType non-Nullable, in its sort key, where a plain = reads the primary key.",
  ],
  [
    "packages/App/FeatureSet/Workers/DataMigrations/ScrubProductAnalyticsAddresses.ts",
    "An ALTER TABLE UPDATE run once by a data migration, not a read.",
  ],
]);

// A `${...}` of a template literal, as the scan reads it.
const PLACEHOLDER: string = "__PLACEHOLDER__";

/*
 * The column itself compared with = (not ==) or IN. Not a property of an
 * object (.primaryEntityType), not Postgres's quoted column, and not the
 * column wrapped in a function, which ends in a bracket before the operator.
 */
const PLAIN_COMPARISON: RegExp =
  /(?<![\w."`])primaryEntityType(?![\w"`])\s*(?:=(?!=)|IN\b)/g;

export interface PlainComparison {
  file: string;
  line: number;
  text: string;
}

function literalText(node: ts.Node): string | null {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return node.text;
  }

  if (ts.isTemplateExpression(node)) {
    return [
      node.head.text,
      ...node.templateSpans.map((span: ts.TemplateSpan): string => {
        return `${PLACEHOLDER}${span.literal.text}`;
      }),
    ].join("");
  }

  return null;
}

// Each plain comparison in one literal's text, as the line it is on.
export function findPlainComparisons(text: string): Array<string> {
  const found: Array<string> = [];

  for (const match of text.matchAll(PLAIN_COMPARISON)) {
    const before: string = text.substring(0, match.index);
    const lineStart: number = before.lastIndexOf("\n") + 1;
    const lineEnd: number = text.indexOf("\n", match.index);

    found.push(
      text.substring(lineStart, lineEnd < 0 ? text.length : lineEnd).trim(),
    );
  }

  return found;
}

// Every plain comparison in a source file's string and template literals.
export function findPlainComparisonsInSource(
  file: string,
  sourceText: string,
): Array<PlainComparison> {
  const source: ts.SourceFile = ts.createSourceFile(
    file,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
  );
  const found: Array<PlainComparison> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    const text: string | null = literalText(node);

    if (text !== null) {
      const line: number =
        source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

      for (const comparison of findPlainComparisons(text)) {
        found.push({ file, line, text: comparison });
      }

      if (ts.isTemplateExpression(node)) {
        for (const span of node.templateSpans) {
          visit(span.expression);
        }
      }

      return;
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

describe("the detector", () => {
  test("finds a plain comparison, however the type is written", () => {
    expect(
      findPlainComparisons(
        `SELECT count() FROM LogItemV3 WHERE projectId = {p0:String} AND primaryEntityType = ${PLACEHOLDER}`,
      ),
    ).toHaveLength(1);
    expect(
      findPlainComparisons("AND primaryEntityType = 'RealUserMonitor'"),
    ).toHaveLength(1);
    expect(
      findPlainComparisons("AND primaryEntityType IN ('Host', 'DockerHost')"),
    ).toHaveLength(1);
    expect(
      findPlainComparisons(
        `(primaryEntityType = '' OR primaryEntityType = ${PLACEHOLDER})`,
      ),
    ).toHaveLength(2);
    expect(
      findPlainComparisons(`primaryEntityType=${PLACEHOLDER}`),
    ).toHaveLength(1);
    expect(
      findPlainComparisons("AND primaryEntityType IN {p3:Array(String)}"),
    ).toHaveLength(1);
  });

  test("leaves the forms the index reads, and what is no comparison", () => {
    for (const text of [
      `assumeNotNull(primaryEntityType) = ${PLACEHOLDER}`,
      `(assumeNotNull(primaryEntityType) IN ('', ${PLACEHOLDER}) AND isNotNull(primaryEntityType))`,
      "assumeNotNull( primaryEntityType ) = 'Host'",
      "ifNull(primaryEntityType, '') != 'RealUserMonitor'",
      "primaryEntityType != 'RealUserMonitor'",
      "SELECT primaryEntityId, primaryEntityType FROM SpanItemV3",
      'SELECT "_id" FROM "TelemetryException" WHERE "primaryEntityType" = $1',
      "data.primaryEntityType === ServiceType.OpenTelemetry",
      "primaryEntityTypeIs(type)",
      "GROUP BY primaryEntityType",
    ]) {
      expect(findPlainComparisons(text)).toEqual([]);
    }
  });

  test("names the line of the literal a comparison is on", () => {
    const source: string = [
      "const a: string = 'nothing here';",
      "const b: Statement = SQL`",
      "  WHERE projectId = ${{ type, value }}",
      "  AND primaryEntityType = ${{ type, value }}`;",
    ].join("\n");

    expect(findPlainComparisonsInSource("x.ts", source)).toEqual([
      {
        file: "x.ts",
        line: 2,
        text: `AND primaryEntityType = ${PLACEHOLDER}`,
      },
    ]);
  });
});

describe("the server code", () => {
  const files: Array<string> = listServerSourceFiles(
    SCANNED_ROOTS,
    FRONTEND_FOLDERS,
  );

  const comparisons: Array<PlainComparison> = files.flatMap(
    (file: string): Array<PlainComparison> => {
      const source: string = fs.readFileSync(
        path.join(REPOSITORY_DIRECTORY, file),
        "utf8",
      );

      return source.includes("primaryEntityType")
        ? findPlainComparisonsInSource(file, source)
        : [];
    },
  );

  test("reads the files that build the type conditions", () => {
    for (const file of [
      "packages/Common/Server/Services/LogAggregationService.ts",
      "packages/Common/Server/Services/TraceAggregationService.ts",
      "packages/Common/Server/Utils/DataSecurity/Telemetry/TelemetryDataScanner.ts",
      "packages/App/FeatureSet/BaseAPI/API/ServiceDependencyTimeseries.ts",
    ]) {
      expect(files).toContain(file);
    }
  });

  test("compares primaryEntityType only in a form its skip index reads", () => {
    expect(
      comparisons
        .filter((comparison: PlainComparison): boolean => {
          return !ALLOWED.has(comparison.file);
        })
        .map((comparison: PlainComparison): string => {
          return `${comparison.file}:${comparison.line} ${comparison.text}`;
        }),
    ).toEqual([]);
  });

  test("a listed file still compares it so: the list only shrinks", () => {
    for (const file of ALLOWED.keys()) {
      expect(
        comparisons.some((comparison: PlainComparison): boolean => {
          return comparison.file === file;
        }),
      ).toBe(true);
    }
  });
});
