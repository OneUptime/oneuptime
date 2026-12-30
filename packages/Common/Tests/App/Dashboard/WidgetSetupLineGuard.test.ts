// UX rule: Docs/ux/README.md#what-never-to-write
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * NO WIDGET WRITES ITS OWN "CLICK TO ..." (issue #7160).
 *
 * A dashboard widget is drawn on the board being edited, in its settings
 * dialog's Live Preview, on a board out of edit mode, on a public
 * dashboard and in a playlist - and a click on it opens its settings in
 * the first place only. A widget that wrote "Click to configure metric"
 * itself said it everywhere. The setup lines are now one table, written
 * for each place (DashboardWidgetSetupCopy), and the few other words a
 * widget has about a click are each drawn only where the click works.
 *
 * This guard reads every text a widget writes (the TypeScript AST: string
 * and template literals and JSX text, never comments) and holds each that
 * asks for a click to that table, or to the short list below with where
 * it is drawn - so a new widget, or a new line on an old one, cannot ask
 * a reader for a click that does nothing. It is pinned on snippets first.
 *
 * Nor does a widget send a reader to its settings (issue #22194): the SLO
 * widget told a visitor of a public dashboard to "Edit the widget to choose
 * an SLO.", and so did a list that follows a label variable. What is wrong is
 * said to everyone; what to do about it is the table's, or in the second list
 * below, drawn only for who can do it.
 */

const WIDGETS_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components",
);

/*
 * Sentences a widget draws and shares with the server or with another part of
 * the page are kept beside the board's other rules. The folder's Components
 * are not read: they are the settings themselves, read by who edits.
 */
const SHARED_WORDS_DIR: string = path.resolve(
  __dirname,
  "../../../Utils/Dashboard",
);

const SETUP_COPY_FILE: string = "DashboardWidgetSetupCopy.ts";

// A text that asks the reader for a click: "Click to ...", "click here".
const ASKS_FOR_A_CLICK: RegExp = /\bclick(?:ing)?\s+(?:to|here|it|on)\b/i;

/*
 * The other texts that ask for a click, each drawn only where the click
 * does what it says.
 */
const ALLOWED: ReadonlyArray<{ file: string; text: string; why: string }> = [
  {
    file: "DashboardResourceHoneycomb.tsx",
    text: "Click to open",
    why: "under a tile that opens its page; the Live Preview draws no such line, and its tiles open nothing (issue #6859)",
  },
  {
    file: "DashboardWidgetFallback.tsx",
    text: "Click it to edit or delete it.",
    why: "drawn only on the board being edited, never on a public dashboard",
  },
  {
    file: "DashboardWidgetZoomHint.tsx",
    text: " · double-click to reset",
    why: "names the double-click only while there is a zoom to undo, and nothing in edit mode",
  },
];

// A text that sends the reader to the widget's settings, or to edit it.
const ASKS_TO_EDIT_THE_WIDGET: RegExp =
  /\b(?:edit|change|configure|open|update|remove|delete|pin)\s+(?:the|this|your)\s+widget\b|\bwidget(?:['’]s)?\s+settings\b|\b(?:its|the)\s+settings\b/i;

// The texts that ask it outside the table, each drawn only for who can do it.
const ALLOWED_TO_ASK_FOR_AN_EDIT: ReadonlyArray<{
  file: string;
  text: string;
  why: string;
}> = [
  {
    file: "SloWidgetSource.ts",
    text: "Rename one, or pin this widget to an SLO.",
    why: "on a line of its own under what is wrong, drawn on the board being edited and in the Live Preview, never for a reader (SloWidgetVariableBinding)",
  },
];

const SOURCE_FILE: RegExp = /\.tsx?$/;
const TEST_FILE: RegExp = /\.test\.tsx?$/;

interface WrittenText {
  file: string;
  line: number;
  text: string;
}

// Every text a source file writes: its string and template literals and JSX text.
function writtenTexts(file: string, source: string): Array<WrittenText> {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const texts: Array<WrittenText> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    let text: string | null = null;

    if (
      ts.isStringLiteral(node) ||
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isTemplateHead(node) ||
      ts.isTemplateMiddle(node) ||
      ts.isTemplateTail(node)
    ) {
      text = node.text;
    } else if (ts.isJsxText(node) && node.text.trim()) {
      text = node.text.trim();
    }

    if (text !== null) {
      texts.push({
        file,
        line:
          sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile))
            .line + 1,
        text,
      });
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return texts;
}

function asksForAClick(text: WrittenText): boolean {
  return ASKS_FOR_A_CLICK.test(text.text);
}

function asksToEditTheWidget(text: WrittenText): boolean {
  return ASKS_TO_EDIT_THE_WIDGET.test(text.text);
}

function widgetFiles(): Array<string> {
  return fs
    .readdirSync(WIDGETS_DIR, { recursive: true })
    .map((entry: string | Buffer): string => {
      return entry.toString();
    })
    .filter((entry: string): boolean => {
      return SOURCE_FILE.test(entry) && !TEST_FILE.test(entry);
    })
    .sort();
}

describe("the reader of a widget's texts", () => {
  test("finds a click asked for in a string, a template and JSX text", () => {
    const found: Array<string> = writtenTexts(
      "Snippet.tsx",
      [
        'const a: string = "Click to configure metric";',
        "const b: string = `Click here to add ${what}.`;",
        "const c = <p>Click on a bar to see more</p>;",
      ].join("\n"),
    )
      .filter(asksForAClick)
      .map((text: WrittenText): string => {
        return text.text.trim();
      });

    expect(found).toEqual([
      "Click to configure metric",
      "Click here to add",
      "Click on a bar to see more",
    ]);
  });

  test("leaves comments, names and words that do not ask for a click", () => {
    const found: Array<WrittenText> = writtenTexts(
      "Snippet.tsx",
      [
        "// Click to configure metric, the old line.",
        "/* click here */",
        "const onClick = () => {};",
        'const d: string = "ClickHouse";',
        'const e: string = "Clicks per minute";',
        "const f = <button onClick={onClick}>Open</button>;",
      ].join("\n"),
    ).filter(asksForAClick);

    expect(found).toEqual([]);
  });
});

describe("no widget asks a reader for a click that does nothing", () => {
  test("the widgets folder is where the widgets are", () => {
    const files: Array<string> = widgetFiles();

    expect(files).toEqual(
      expect.arrayContaining([
        SETUP_COPY_FILE,
        "DashboardChartComponent.tsx",
        "DashboardValueComponent.tsx",
        "DashboardSloComponent.tsx",
        "DashboardProductAnalyticsWidget.tsx",
      ]),
    );
  });

  test("a widget's click is the setup table's, or one drawn only where it works", () => {
    const unexpected: Array<WrittenText> = [];
    const allowedFound: Set<string> = new Set<string>();

    for (const file of widgetFiles()) {
      if (path.basename(file) === SETUP_COPY_FILE) {
        continue;
      }

      const source: string = fs.readFileSync(
        path.join(WIDGETS_DIR, file),
        "utf8",
      );

      for (const text of writtenTexts(file, source).filter(asksForAClick)) {
        const allowed: boolean = ALLOWED.some(
          (entry: { file: string; text: string }): boolean => {
            return entry.file === file && entry.text === text.text;
          },
        );

        if (allowed) {
          allowedFound.add(`${file}: ${text.text}`);
        } else {
          unexpected.push(text);
        }
      }
    }

    expect(unexpected).toEqual([]);

    // The list holds only what is still written: a line removed leaves it.
    expect(Array.from(allowedFound).sort()).toEqual(
      ALLOWED.map((entry: { file: string; text: string }): string => {
        return `${entry.file}: ${entry.text}`;
      }).sort(),
    );
  });

  test("the setup table asks for a click only on the board being edited", () => {
    const source: string = fs.readFileSync(
      path.join(WIDGETS_DIR, SETUP_COPY_FILE),
      "utf8",
    );
    const sourceFile: ts.SourceFile = ts.createSourceFile(
      SETUP_COPY_FILE,
      source,
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TS,
    );
    const placesOfClicks: Array<string> = [];

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      // A place's line: `[DashboardWidgetPlace.X]: translationKey("...")`.
      if (
        ts.isPropertyAssignment(node) &&
        ts.isComputedPropertyName(node.name) &&
        !ts.isObjectLiteralExpression(node.initializer) &&
        writtenTexts(
          SETUP_COPY_FILE,
          node.initializer.getText(sourceFile),
        ).some(asksForAClick)
      ) {
        placesOfClicks.push(node.name.expression.getText(sourceFile));
      }

      ts.forEachChild(node, visit);
    };

    visit(sourceFile);

    /*
     * A metric, a query, an SLO, a Table's column, a Trace Table's dimension,
     * and Cloud Cost's account, cost group and cost view.
     */
    expect(placesOfClicks).toEqual([
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
      "DashboardWidgetPlace.EditedBoard",
    ]);
  });

  test.each([
    [
      "the Chart widget's",
      /Click here to add a (metric|aggregation)|a aggregation/,
      'setError("Please select a aggregation. Click here to add a aggregation.");',
    ],
    /*
     * The metric Table's and the Trace Table's (issue #7329): one line for
     * every place, in English - a reader's board told to add a column, and
     * a table stopped on an aggregation its picker already showed.
     */
    [
      "the metric Table's",
      /Add a metric column with a Metric Name|Pick an aggregation for your first metric column/,
      'setError(\n  "Pick an aggregation for your first metric column.",\n);',
    ],
    [
      "the Trace Table's",
      /dimension in the widget settings to populate this table/,
      'const line = <div>{t("Choose a “Group rows by” dimension in the widget settings to populate this table.")}</div>;',
    ],
  ])(
    "%s old lines are written nowhere in the Dashboard",
    (_widget: string, oldLine: RegExp, snippet: string) => {
      const dashboardSource: string = path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src",
      );
      const found: Array<string> = [];

      for (const entry of fs.readdirSync(dashboardSource, {
        recursive: true,
      })) {
        const file: string = entry.toString();

        if (!SOURCE_FILE.test(file)) {
          continue;
        }

        const source: string = fs.readFileSync(
          path.join(dashboardSource, file),
          "utf8",
        );

        // Only a file that holds the words anywhere is read as syntax.
        if (!oldLine.test(source)) {
          continue;
        }

        for (const text of writtenTexts(file, source)) {
          if (oldLine.test(text.text)) {
            found.push(`${file}:${text.line} ${text.text}`);
          }
        }
      }

      expect(found).toEqual([]);

      // And the reader finds them where they are written.
      expect(
        writtenTexts("Snippet.tsx", snippet).filter(
          (text: WrittenText): boolean => {
            return oldLine.test(text.text);
          },
        ).length,
      ).toBe(1);
    },
  );
});

describe("no widget sends a reader to its settings (issue #22194)", () => {
  test("finds the lines the widgets had, and leaves what a reader can do", () => {
    const found: Array<string> = writtenTexts(
      "Snippet.ts",
      [
        'const a: string = "The dashboard variable this widget follows was removed. Edit the widget to choose an SLO.";',
        "const b: string = `More than one SLO is named “${name}”. Rename one, or pin this widget to an SLO.`;",
        'const c: string = "Pick the account, cost group or cost view this widget covers in its settings.";',
        'const d: string = "Choose a “Group rows by” dimension in the widget settings to populate this table.";',
        'const e: string = "Choose an SLO in the toolbar to see it here.";',
        "const f: string = `This widget's variable was removed.`;",
        "// Edit the widget to choose an SLO.",
      ].join("\n"),
    )
      .filter(asksToEditTheWidget)
      .map((text: WrittenText): string => {
        return text.text.trim();
      });

    expect(found).toEqual([
      "The dashboard variable this widget follows was removed. Edit the widget to choose an SLO.",
      "”. Rename one, or pin this widget to an SLO.",
      "Pick the account, cost group or cost view this widget covers in its settings.",
      "Choose a “Group rows by” dimension in the widget settings to populate this table.",
    ]);
  });

  test("a widget's word about its settings is the setup table's, or drawn only for who can open them", () => {
    const sources: Array<{ file: string; source: string }> = [
      ...widgetFiles()
        .filter((file: string): boolean => {
          return path.basename(file) !== SETUP_COPY_FILE;
        })
        .map((file: string): { file: string; source: string } => {
          return {
            file,
            source: fs.readFileSync(path.join(WIDGETS_DIR, file), "utf8"),
          };
        }),
      ...fs
        .readdirSync(SHARED_WORDS_DIR)
        .filter((file: string): boolean => {
          return SOURCE_FILE.test(file) && !TEST_FILE.test(file);
        })
        .sort()
        .map((file: string): { file: string; source: string } => {
          return {
            file,
            source: fs.readFileSync(path.join(SHARED_WORDS_DIR, file), "utf8"),
          };
        }),
    ];

    // Both folders are read: the SLO widget, and the words it shares.
    expect(
      sources.map((entry: { file: string }): string => {
        return entry.file;
      }),
    ).toEqual(
      expect.arrayContaining([
        "DashboardSloComponent.tsx",
        "DashboardCloudCostComponent.tsx",
        "LabelVariable.ts",
        "SloWidgetSource.ts",
        "WidgetVariableWords.ts",
      ]),
    );

    const found: Array<string> = sources
      .flatMap(
        (entry: { file: string; source: string }): Array<WrittenText> => {
          return writtenTexts(entry.file, entry.source).filter(
            asksToEditTheWidget,
          );
        },
      )
      .map((text: WrittenText): string => {
        return `${text.file}: ${text.text}`;
      });

    // No other, and the list holds only what is still written.
    expect(found).toEqual(
      ALLOWED_TO_ASK_FOR_AN_EDIT.map(
        (entry: { file: string; text: string }): string => {
          return `${entry.file}: ${entry.text}`;
        },
      ),
    );
  });
});
