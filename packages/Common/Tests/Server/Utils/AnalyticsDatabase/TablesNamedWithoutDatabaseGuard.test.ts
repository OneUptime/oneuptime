import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { REPOSITORY_DIRECTORY } from "../../../Helpers/TagStripScan";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * GUARD: CODE NAMES A CLICKHOUSE TABLE WITHOUT A DATABASE (#12647).
 *
 * CLICKHOUSE_DATABASE names the database OneUptime's tables are in
 * (`oneuptime` by default), and every read and write goes through a
 * connection opened on it. So a table named without a database
 * (AnalyticsTableName.Span) is always the server's own, and
 * StatementGenerator names the same database from the connection.
 *
 * Five places named `oneuptime` outright:
 *
 *   - the service dependency job's project scans;
 *   - the dependency timeseries API;
 *   - the client-span dependency, message queue and database endpoint
 *     discovery queries.
 *
 * On a server whose CLICKHOUSE_DATABASE is anything else, they read
 * another database's tables. Where there is no `oneuptime` database, they
 * failed every time.
 *
 * This reads every string and template literal in the code (a comment is
 * not one) and fails on `oneuptime.` before an analytics table. That means
 * a name that starts with one of AnalyticsTableName's (MetricItemV3Local
 * too), an earlier version of one (MetricItemV2), or a `${...}` that names
 * a table.
 */

// Where code lives, from the repository's root.
const SOURCE_ROOTS: ReadonlyArray<string> = ["packages", "ee"];

const SKIPPED_FOLDERS: ReadonlySet<string> = new Set<string>([
  "node_modules",
  "build",
  "dist",
  "coverage",
  "playwright-report",
  "test-results",
  "Tests",
]);

const SOURCE_FILE: RegExp = /\.tsx?$/;

// What a file must hold for its literals to be read at all.
const MAY_NAME_THE_DATABASE: RegExp = /oneuptime[`"]?\.(?:\$\{|[A-Z])/;

// `oneuptime.` (its name quoted or not) and the name after it.
const QUALIFIED_NAME: RegExp =
  /(?:^|[^A-Za-z0-9_.])[`"]?oneuptime[`"]?\.(\$\{[^}]*\}|[A-Za-z_][A-Za-z0-9_]*)/g;

const TABLE_NAMES: ReadonlyArray<string> = Object.values(
  AnalyticsTableName,
) as Array<string>;

// A table's version, as it starts what follows a name: V2, V3.
const VERSION: RegExp = /^V\d+/;

// A `${...}` that names a table: `${tableName}`, `${AnalyticsTableName.Span}`.
const NAMES_A_TABLE: RegExp = /table/i;

// A name of an analytics table, of an earlier version of one, or of a table made from one.
function isAnalyticsTableName(name: string): boolean {
  return TABLE_NAMES.some((table: string): boolean => {
    // The table, or one made from it (MetricItemV3Local).
    if (name.startsWith(table)) {
      return true;
    }

    // An earlier version of it (MetricItemV2 for MetricItemV3).
    const unversioned: string = table.replace(/V\d+$/, "");

    return (
      unversioned !== table &&
      name.startsWith(unversioned) &&
      VERSION.test(name.slice(unversioned.length))
    );
  });
}

// What follows `oneuptime.` names a table: a table's name, or `${...}` naming one.
function namesATable(name: string): boolean {
  if (name.startsWith("${")) {
    return NAMES_A_TABLE.test(name);
  }

  return isAnalyticsTableName(name);
}

interface NamedDatabase {
  file: string;
  line: number;
  // What the literal names, as written: `oneuptime.SpanItemV3`.
  names: string;
}

/*
 * Each place a file's string or template literals name a table in the
 * `oneuptime` database. A template's `${...}` is read as written.
 */
function namedDatabasesIn(
  file: string,
  sourceText: string,
): Array<NamedDatabase> {
  if (!MAY_NAME_THE_DATABASE.test(sourceText)) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    file,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
  );
  const found: Array<NamedDatabase> = [];

  const read: (node: ts.Node, text: string) => void = (
    node: ts.Node,
    text: string,
  ): void => {
    const firstLine: number =
      source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

    for (const match of text.matchAll(QUALIFIED_NAME)) {
      if (namesATable(match[1]!)) {
        found.push({
          file,
          // The literal's first line, and the lines it runs before the name.
          line: firstLine + text.slice(0, match.index).split("\n").length - 1,
          names: `oneuptime.${match[1]!}`,
        });
      }
    }
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      read(node, node.text);
      return;
    }

    if (ts.isTemplateExpression(node)) {
      read(
        node,
        [
          node.head.text,
          ...node.templateSpans.map((span: ts.TemplateSpan): string => {
            return `\${${span.expression.getText(source)}}${span.literal.text}`;
          }),
        ].join(""),
      );
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}

// Every .ts and .tsx file of the code, by path from the repository's root.
function sourceFiles(): Array<string> {
  const files: Array<string> = [];

  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      if (entry.name.startsWith(".") || SKIPPED_FOLDERS.has(entry.name)) {
        continue;
      }

      const fullPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (
        entry.isFile() &&
        SOURCE_FILE.test(entry.name) &&
        !entry.name.endsWith(".d.ts") &&
        !entry.name.includes(".test.")
      ) {
        files.push(
          path
            .relative(REPOSITORY_DIRECTORY, fullPath)
            .split(path.sep)
            .join("/"),
        );
      }
    }
  };

  for (const root of SOURCE_ROOTS) {
    const directory: string = path.join(REPOSITORY_DIRECTORY, root);

    if (fs.existsSync(directory)) {
      walk(directory);
    }
  }

  return files.sort();
}

function namesIn(sourceText: string): Array<string> {
  return namedDatabasesIn("Example.ts", sourceText).map(
    (named: NamedDatabase): string => {
      return named.names;
    },
  );
}

describe("the detector", () => {
  test("finds each table #12647 found named in the oneuptime database", () => {
    // The service dependency job's project scans, as they were.
    expect(
      namesIn(`
        const spanSql: string = \`
          SELECT DISTINCT projectId
          FROM oneuptime.SpanItemV3
          WHERE startTime >= \${window.startSql}
        \`;
        const metricSql: string = \`
          SELECT DISTINCT projectId
          FROM oneuptime.MetricItemV3
          WHERE name = 'traces_service_graph_request_total'
        \`;
      `),
    ).toEqual(["oneuptime.SpanItemV3", "oneuptime.MetricItemV3"]);

    // The discovery queries' tables, as they were.
    expect(
      namesIn(`
        const SPAN_TABLE: string = \`oneuptime.\${AnalyticsTableName.Span}\`;
        const METRIC_TABLE: string = \`oneuptime.\${AnalyticsTableName.Metric}\`;
      `),
    ).toEqual([
      "oneuptime.${AnalyticsTableName.Span}",
      "oneuptime.${AnalyticsTableName.Metric}",
    ]);
  });

  test("finds a table named in quotes, a table made from one, an earlier version, and one named in a plain string", () => {
    expect(
      namesIn(`
        const a: string = "SELECT count() FROM \`oneuptime\`.SpanItemV3";
        const b: string = 'INSERT INTO "oneuptime".LogItemV3 FORMAT JSONEachRow';
        const c: string = \`ALTER TABLE oneuptime.MetricItemV3Local ADD COLUMN x String\`;
        const d: string = \`SELECT * FROM oneuptime.MetricItemV2 LIMIT 1\`;
        const e: string = \`SELECT * FROM oneuptime.\${model.tableName}\`;
      `),
    ).toEqual([
      "oneuptime.SpanItemV3",
      "oneuptime.LogItemV3",
      "oneuptime.MetricItemV3Local",
      "oneuptime.MetricItemV2",
      "oneuptime.${model.tableName}",
    ]);
  });

  test("leaves comments, attribute names, other keys and tables named without a database alone", () => {
    expect(
      namesIn(`
        // Reads FROM oneuptime.SpanItemV3, as a comment may say.
        /* INSERT INTO oneuptime.LogItemV3 */
        const attribute: string = "oneuptime.derived.rule_id";
        const marker: unique symbol = Symbol.for("oneuptime.FeedMarkdown.MarkdownText");
        const exporter: string = \`exporters.otlp_http/oneuptime.\${setting}\`;
        const resource: string = "resource.oneuptime.rum.client.kind";
        const cluster: string = "ALTER TABLE x ON CLUSTER 'oneuptime' DROP COLUMN y";
        const bare: string = \`SELECT count() FROM \${AnalyticsTableName.Span}\`;
        const own: string = \`SELECT count() FROM \${database}.\${model.tableName}\`;
        const system: string = "SELECT name FROM system.tables WHERE database = currentDatabase()";
        const other: string = "SELECT * FROM myoneuptime.SpanItemV3";
      `),
    ).toEqual([]);
  });

  test("says where, by file and the line the name is on", () => {
    expect(
      namedDatabasesIn(
        "packages/Example.ts",
        [
          "const a: number = 1;",
          'const b: string = "FROM oneuptime.SpanItemV3";',
          "const c: string = `",
          "  SELECT count()",
          "  FROM oneuptime.MetricItemV3",
          "  WHERE time >= now() - INTERVAL 1 MINUTE",
          "`;",
        ].join("\n"),
      ),
    ).toEqual([
      {
        file: "packages/Example.ts",
        line: 2,
        names: "oneuptime.SpanItemV3",
      },
      {
        file: "packages/Example.ts",
        line: 5,
        names: "oneuptime.MetricItemV3",
      },
    ]);
  });

  test("knows every analytics table by name", () => {
    for (const table of TABLE_NAMES) {
      expect(isAnalyticsTableName(table)).toBe(true);
    }
    expect(isAnalyticsTableName("SpanItemV2")).toBe(true);
    expect(isAnalyticsTableName("FeedMarkdown")).toBe(false);
    expect(isAnalyticsTableName("derived")).toBe(false);
  });
});

describe("the code", () => {
  const files: Array<string> = sourceFiles();

  test("reads the code that named the oneuptime database, and more", () => {
    expect(files.length).toBeGreaterThan(1000);
    expect(files).toEqual(
      expect.arrayContaining([
        "packages/App/FeatureSet/Workers/Jobs/TelemetryEntity/ComputeServiceDependencies.ts",
        "packages/App/FeatureSet/BaseAPI/API/ServiceDependencyTimeseries.ts",
        "packages/Common/Server/Utils/Telemetry/ServiceDependencyDiscovery.ts",
        "packages/Common/Server/Utils/Telemetry/MessageQueueDiscovery.ts",
        "packages/Common/Server/Utils/Telemetry/DatabaseEndpointDiscovery.ts",
      ]),
    );
  });

  test("names every analytics table without a database", () => {
    const found: Array<NamedDatabase> = files.flatMap(
      (file: string): Array<NamedDatabase> => {
        return namedDatabasesIn(
          file,
          fs.readFileSync(path.join(REPOSITORY_DIRECTORY, file), "utf8"),
        );
      },
    );

    expect(found).toEqual([]);
  });
});
