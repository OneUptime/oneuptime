import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  listScanRoots,
  listSourceFiles,
  toRelativePath,
} from "../ForeignHiddenRuleGuard";
import {
  getDetailCellClassNames,
  getDetailCellSpan,
  getDetailColumnCount,
  getDetailGridClassName,
  MAX_DETAIL_COLUMNS,
} from "../../UI/Components/Detail/DetailGridLayout";
import {
  getResourceGridClassNames,
  getResourceGridMatrixWidthInRem,
  getResourceGridMostQueriedColumns,
  getResourceGridQueryWidthInRem,
  RESOURCE_GRID_SIZES,
  RESOURCE_GRID_WIDEST_QUERY_IN_REM,
  ResourceGridClassNames,
} from "../../UI/Components/StatusPage/ResourceGridLayout";
import {
  getPublicResourceGridClassNames,
  getPublicResourceGridStackVariant,
  PUBLIC_RESOURCE_GRID_SIZES,
  PublicResourceGridClassNames,
} from "../../UI/Components/StatusPage/PublicResourceGridLayout";
import { getInertButtonFocusRingClassName } from "../../UI/Components/Button/ButtonStates";
import * as EventHeaderLayout from "../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import * as EventStateTrack from "../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateTrack";
import * as AIInvestigationHeaderStatus from "../../../App/FeatureSet/Dashboard/src/Components/AI/AIInvestigationHeaderStatus";
import * as PublishingNotice from "../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenancePublishingNotice";

/*
 * CLASSES PUT TOGETHER WHILE THE CODE RUNS (#12407).
 *
 * The frontends' pages link a stylesheet compiled when their bundles are
 * built (Common/UI/esbuild-tailwind.js), from the classes their files spell
 * out. Tailwind's runtime, which they loaded before, styled whatever class
 * appeared in the page, so code could put a class together from a value -
 * `md:col-span-${columns}`, a container query of a width it works out - and
 * the runtime wrote it. The build cannot see such a class: the code says
 * which ones it can be, in a comment the build expands
 * (tailwind-runtime-classes: md:col-span-{1..12}), and the code's own
 * outputs are held to it here.
 *
 * The guard reads every browser module (the frontends' src, Common/UI and,
 * when the checkout has it, ee/'s screens) and finds the text a template or
 * a + glues to a value where a class is written: a Tailwind utility's name
 * (bg-, grid-cols-), a variant (md:, hover:, [@container...]:) or an
 * arbitrary value's bracket (w-[). Each place found has been looked at; a
 * new one fails here until it has been too. A class glued from two values
 * (`${variant}${className}`) has no text to find: those helpers are held
 * to their declarations below, each with every value it is given.
 */

// packages/Common/Tests/UI -> the repository root.
const REPOSITORY_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const ESBUILD_TAILWIND_PATH: string = path.resolve(
  __dirname,
  "..",
  "..",
  "UI",
  "esbuild-tailwind.js",
);

interface EsbuildTailwindModule {
  readFiles: (
    files: Array<string>,
    extract: (line: string) => Array<string>,
  ) => { candidates: Array<string>; declared: Array<string> };
  createExtractor: () => (line: string) => Array<string>;
  getStylesheetCandidates: (read: {
    candidates: Iterable<string>;
    declared: Iterable<string>;
  }) => Set<string>;
}

// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
const EsbuildTailwind: EsbuildTailwindModule = require(
  ESBUILD_TAILWIND_PATH,
) as EsbuildTailwindModule;

/*
 * THE DETECTOR.
 *
 * The end of a template's text, or of a string before a +, as a class
 * token ends in it when the value comes next.
 */
const UTILITY: string =
  "-?(?:m[xytrblse]?|p[xytrblse]?|w|h|size|min-w|max-w|min-h|max-h|gap(?:-[xy])?|space-[xy]|inset(?:-[xy])?|top|right|bottom|left|start|end|z|order|col-span|col-start|col-end|row-span|row-start|row-end|grid-cols|grid-rows|auto-cols|auto-rows|basis|grow|shrink|flex|text|bg|border(?:-[xytrblse])?|ring(?:-offset)?|outline(?:-offset)?|divide(?:-[xy])?|from|via|to|fill|stroke|shadow|opacity|rounded(?:-[tblrse]{1,2})?|translate-[xy]|rotate|scale(?:-[xy])?|skew-[xy]|leading|tracking|font|decoration|underline-offset|indent|columns|aspect|duration|delay|ease|animate|blur|brightness|contrast|grayscale|saturate|sepia|backdrop-[a-z]+|line-clamp|accent|caret|placeholder|scroll-[mp][xytrblse]?|origin|cursor|object|list|content|will-change|transition)-";

const VARIANT: string =
  "(?:sm|md|lg|xl|2xl|max-(?:sm|md|lg|xl|2xl)|min-\\[[^\\]\\s]*\\]|max-\\[[^\\]\\s]*\\]|hover|focus|focus-visible|focus-within|active|visited|disabled|enabled|checked|required|invalid|first|last|only|odd|even|empty|open|dark|rtl|ltr|print|motion-safe|motion-reduce|before|after|placeholder|file|marker|selection|group-[\\w-]+(?:/[\\w-]+)?|peer-[\\w-]+(?:/[\\w-]+)?|aria-[\\w-]+|data-[\\w-]+|supports-[\\w-]+|has-[\\w\\[\\]=-]+|\\[[^\\]\\s]*\\])";

const GLUED_TEXT: RegExp = new RegExp(
  [
    // A utility's name, after any variants: bg-, md:grid-cols-, w-[.
    `(?:^|[\\s"'\`])((?:${VARIANT}:)*!?${UTILITY}\\[?)$`,
    // Variants alone: md:, group-hover:, [&>div]:.
    `(?:^|[\\s"'\`])((?:${VARIANT}:)+)$`,
    // An arbitrary value's bracket after a name the list above lacks.
    `(-\\[)$`,
    // An arbitrary variant left open: [@container(min-width:.
    `(?:^|[\\s"'\`])((?:${VARIANT}:)*\\[[@&][^\\]\\s"'\`]*)$`,
  ].join("|"),
);

const gluedTextOf: (text: string) => string | null = (
  text: string,
): string | null => {
  const match: RegExpMatchArray | null = text.match(GLUED_TEXT);

  if (!match) {
    return null;
  }

  return match[1] || match[2] || match[3] || match[4] || null;
};

// The text of a string, or the last text of a template or of a + of them.
const trailingTextOf: (node: ts.Expression) => string | null = (
  node: ts.Expression,
): string | null => {
  if (ts.isParenthesizedExpression(node)) {
    return trailingTextOf(node.expression);
  }

  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return node.text;
  }

  if (ts.isTemplateExpression(node)) {
    return node.templateSpans[node.templateSpans.length - 1]!.literal.text;
  }

  if (
    ts.isBinaryExpression(node) &&
    node.operatorToken.kind === ts.SyntaxKind.PlusToken
  ) {
    return trailingTextOf(node.right);
  }

  return null;
};

/*
 * Every place a file glues class text to a value, as the text and what
 * comes after it: "md:col-span-${…}", "h-" + ….
 */
const findGluedClassText: (
  fileName: string,
  source: string,
) => Array<string> = (fileName: string, source: string): Array<string> => {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    fileName,
    source,
    ts.ScriptTarget.Latest,
    true,
    fileName.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const found: Array<string> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isTemplateExpression(node)) {
      const texts: Array<string> = [
        node.head.text,
        ...node.templateSpans.map((span: ts.TemplateSpan): string => {
          return span.literal.text;
        }),
      ];

      for (let index: number = 0; index < node.templateSpans.length; index++) {
        const glued: string | null = gluedTextOf(texts[index]!);

        if (glued !== null) {
          found.push(`${glued}\${…}`);
        }
      }
    } else if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.PlusToken
    ) {
      const text: string | null = trailingTextOf(node.left);
      const glued: string | null = text === null ? null : gluedTextOf(text);

      if (glued !== null) {
        found.push(`"${glued}" + …`);
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return found;
};

/*
 * Every place found in the tree, each looked at. Under "declared", the file
 * declares each class it can put together there, and a test below holds it
 * to that; the rest are no class at all.
 */
const REVIEWED: Record<string, Array<string>> = {
  // Declared: basis-[4.8em].
  "packages/App/FeatureSet/Dashboard/src/Components/DataObservability/LineageGraph.tsx":
    ["basis-[${…}"],
  // Declared: every width and class it can put together (atContainerWidth's callers too).
  "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout.ts":
    ["[@container(min-width:${…}", "grid-cols-${…}"],
  // React keys.
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/EscalationRule/EscalationRuleReadiness.tsx":
    ["gap-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/FinalScheduleSummary.tsx":
    ["gap-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerRotationSummary.tsx":
    ["order-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ResponderReadinessCard.tsx":
    ["gap-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/TimelineRow.tsx":
    ["gap-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDateRange.tsx":
    ["start-${…}", "end-${…}"],
  "packages/App/FeatureSet/Dashboard/src/Pages/Host/View/ServiceView.tsx": [
    "transition-${…}",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/Host/View/SystemdUnitView.tsx": [
    "transition-${…}",
  ],
  "packages/App/FeatureSet/Dashboard/src/Pages/OnCallDuty/Readiness.tsx": [
    "via-${…}",
  ],
  // Declared: sm:col-span-{1..12} sm:grid-cols-{1..12}.
  "packages/Common/UI/Components/Detail/Detail.tsx": [
    '"sm:col-span-" + …',
    "sm:grid-cols-${…}",
  ],
  // Declared: every tier's columns, spans and rules.
  "packages/Common/UI/Components/Detail/DetailGridLayout.ts": [
    "grid-cols-${…}",
    "col-span-${…}",
  ],
  // Declared: sm:col-span-{1..12} sm:grid-cols-{1..12}.
  "packages/Common/UI/Components/Detail/DetailSkeleton.tsx": [
    "sm:col-span-${…}",
    "sm:grid-cols-${…}",
  ],
  // Inputs' keys.
  "packages/Common/UI/Components/Filters/DateFilter.tsx": [
    "-start-${…}",
    "-end-${…}",
  ],
  // Declared: md:col-span-{1..12} md:grid-cols-{1..12}.
  "packages/Common/UI/Components/Forms/BasicForm.tsx": [
    "md:col-span-${…}",
    "md:grid-cols-${…}",
    "md:grid-cols-${…}",
  ],
  // Declared: h- on Tailwind's spacing scale.
  "packages/Common/UI/Components/Graphs/DayUptimeGraph.tsx": ['"h-" + …'],
  // A menu item's id.
  "packages/Common/UI/Components/Navbar/NavBar.tsx": ["right-${…}"],
  "packages/Common/UI/Components/Navbar/NavBarMobileMenu.tsx": ["right-${…}"],
  // Declared: every query the editor's and the public grid can name.
  "packages/Common/UI/Components/StatusPage/ResourceGridLayout.ts": [
    "[@container(max-width:${…}",
    "[@container_not_(max-width:${…}",
  ],
};

// The classes the build compiles the stylesheet for, from these files alone.
const classesTheBuildHas: (files: Array<string>) => Set<string> = (
  files: Array<string>,
): Set<string> => {
  return EsbuildTailwind.getStylesheetCandidates(
    EsbuildTailwind.readFiles(
      files.map((file: string): string => {
        return path.resolve(REPOSITORY_ROOT, file);
      }),
      EsbuildTailwind.createExtractor(),
    ),
  );
};

const tokensOf: (...classNames: Array<string>) => Array<string> = (
  ...classNames: Array<string>
): Array<string> => {
  return classNames
    .join(" ")
    .split(/\s+/)
    .filter((token: string): boolean => {
      return token.length > 0;
    });
};

// The tokens the build does not have: none, for a helper held to its declarations.
const missingFrom: (
  built: Set<string>,
  tokens: Iterable<string>,
) => Array<string> = (
  built: Set<string>,
  tokens: Iterable<string>,
): Array<string> => {
  return Array.from(new Set<string>(tokens)).filter(
    (token: string): boolean => {
      return !built.has(token);
    },
  );
};

describe("the detector", () => {
  test("control: what counts as class text glued to a value", () => {
    const source: string = [
      "const a = `p-4 bg-${color}-50 ${extra}`;",
      "const b = `md:${x}`;",
      'const c = "h-" + height;',
      'const d = prefix + "grid-cols-" + n;',
      "const e = `[@container(min-width:${width}rem)]:grid`;",
      "const f = `w-[${n}px]`;",
      "const g = `group-hover:opacity-${o}`;",
    ].join("\n");

    expect(findGluedClassText("a.ts", source)).toEqual([
      "bg-${…}",
      "md:${…}",
      '"h-" + …',
      '"grid-cols-" + …',
      "[@container(min-width:${…}",
      "w-[${…}",
      "group-hover:opacity-${…}",
    ]);
  });

  test("control: what is no class", () => {
    const source: string = [
      "const a = `${first} ${second}`;",
      "const b = `mailto:${email}`;",
      "const c = `group:${key}`;",
      "const d = `https://${host}/${path}`;",
      "const e = `${count} items`;",
      'const f = "Hello, " + name;',
      "const g = `${prefix}${suffix}`;",
    ].join("\n");

    expect(findGluedClassText("a.ts", source)).toEqual([]);
  });

  test("reads TSX", () => {
    expect(
      findGluedClassText(
        "a.tsx",
        "const A = () => <div className={`flex gap-${gap}`} />;",
      ),
    ).toEqual(["gap-${…}"]);
  });
});

describe("classes glued to a value in the browser modules", () => {
  test("are only the ones that have been looked at", () => {
    const found: Record<string, Array<string>> = {};
    let filesRead: number = 0;

    for (const root of listScanRoots(REPOSITORY_ROOT)) {
      for (const file of listSourceFiles(root)) {
        filesRead++;

        const glued: Array<string> = findGluedClassText(
          file,
          fs.readFileSync(file, "utf8"),
        );

        if (glued.length > 0) {
          found[toRelativePath(REPOSITORY_ROOT, file)] = glued;
        }
      }
    }

    // The walk read the tree, not nothing.
    expect(filesRead).toBeGreaterThan(5000);
    expect(found).toEqual(REVIEWED);
  }, 300000);
});

describe("each helper that puts classes together, held to what it declares", () => {
  test("the editor's resource grid, for any count of columns", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/StatusPage/ResourceGridLayout.ts",
    ]);

    for (let columns: number = 0; columns <= 60; columns++) {
      const classNames: ResourceGridClassNames =
        getResourceGridClassNames(columns);

      expect({
        columns,
        missing: missingFrom(built, tokensOf(...Object.values(classNames))),
      }).toEqual({ columns, missing: [] });
    }
  });

  test("the public status page's resource grid, for any count of columns", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/StatusPage/ResourceGridLayout.ts",
      "packages/Common/UI/Components/StatusPage/PublicResourceGridLayout.ts",
    ]);

    for (let columns: number = 0; columns <= 60; columns++) {
      const classNames: PublicResourceGridClassNames =
        getPublicResourceGridClassNames(columns);
      const tokens: Array<string> = tokensOf(
        classNames.grid,
        classNames.table,
        classNames.head,
        classNames.body,
        classNames.row,
        classNames.cellLabel,
        classNames.cellStatus,
        classNames.cellEmpty,
      );

      for (const isLastRow of [true, false]) {
        tokens.push(...tokensOf(classNames.getRowHeading({ isLastRow })));

        for (const isLastColumn of [true, false]) {
          for (const isEmpty of [true, false]) {
            tokens.push(
              ...tokensOf(
                classNames.getCell({ isLastRow, isLastColumn, isEmpty }),
              ),
            );
          }
        }
      }

      for (const isLastColumn of [true, false]) {
        tokens.push(...tokensOf(classNames.getColumnHeading({ isLastColumn })));
      }

      expect({ columns, missing: missingFrom(built, tokens) }).toEqual({
        columns,
        missing: [],
      });
    }
  });

  test("a grid's queries count its columns up to as many as fit in 240rem, and draw what they did until there", () => {
    expect(RESOURCE_GRID_WIDEST_QUERY_IN_REM).toBe(240);
    expect(getResourceGridMostQueriedColumns()).toBe(18);
    expect(getResourceGridMostQueriedColumns(PUBLIC_RESOURCE_GRID_SIZES)).toBe(
      26,
    );

    for (let columns: number = 1; columns <= 18; columns++) {
      // Up to the widest query: the width the matrix needs, as always.
      expect(getResourceGridQueryWidthInRem(columns)).toBe(
        getResourceGridMatrixWidthInRem(columns),
      );
    }

    expect(getResourceGridQueryWidthInRem(18)).toBe(240);
    expect(getResourceGridQueryWidthInRem(19)).toBe(240);
    expect(getResourceGridQueryWidthInRem(500)).toBe(240);
    // What the matrix needs is still what it needs.
    expect(getResourceGridMatrixWidthInRem(19)).toBe(253);

    expect(getResourceGridQueryWidthInRem(26, PUBLIC_RESOURCE_GRID_SIZES)).toBe(
      237.5,
    );
    expect(getPublicResourceGridStackVariant(27)).toBe(
      "[@container(max-width:237.5rem)]:",
    );
    expect(getPublicResourceGridStackVariant(3)).toBe(
      "[@container(max-width:36.25rem)]:",
    );
    expect(RESOURCE_GRID_SIZES.columnWidthInRem).toBe(13);
  });

  test("a detail card's grid and cells, for every count of columns and any spans", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/Detail/DetailGridLayout.ts",
    ]);
    const spanLists: Array<Array<number | undefined>> = [
      [],
      [undefined],
      [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
      [2, 1, 3, undefined, 12, 1, 5, 2],
      [12, 12, 1],
      [3, 3, 3, 3, 3, 3, 3],
      [7, 6, 5, 4, 3, 2, 1],
      [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
    ];

    for (
      let columns: number = 0;
      columns <= MAX_DETAIL_COLUMNS + 2;
      columns++
    ) {
      const tokens: Array<string> = tokensOf(getDetailGridClassName(columns));

      for (const spans of spanLists) {
        tokens.push(...tokensOf(...getDetailCellClassNames(spans, columns)));
      }

      expect({ columns, missing: missingFrom(built, tokens) }).toEqual({
        columns,
        missing: [],
      });
    }
  });

  test("a detail card's fields and its compact skeleton, at every span and count of columns", () => {
    const detail: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/Detail/Detail.tsx",
    ]);
    const skeleton: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/Detail/DetailSkeleton.tsx",
    ]);

    for (let columns: number = 1; columns <= MAX_DETAIL_COLUMNS; columns++) {
      // Detail.tsx: "sm:col-span-" + field.colSpan, sm:grid-cols-${columns}.
      expect(detail.has(`sm:col-span-${columns}`)).toBe(true);
      expect(detail.has(`sm:grid-cols-${columns}`)).toBe(true);

      // DetailSkeleton.tsx: its column count, and each span it allows.
      const count: number = getDetailColumnCount(columns);

      expect(skeleton.has(`sm:grid-cols-${count}`)).toBe(true);

      for (let span: number = 1; span <= MAX_DETAIL_COLUMNS + 3; span++) {
        expect(
          skeleton.has(`sm:col-span-${getDetailCellSpan(span, count)}`),
        ).toBe(true);
      }
    }
  });

  test("a form's columns and full-width rows, for every count of columns", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/Forms/BasicForm.tsx",
    ]);

    for (let columns: number = 1; columns <= 12; columns++) {
      expect(built.has(`md:col-span-${columns}`)).toBe(true);
      expect(built.has(`md:grid-cols-${columns}`)).toBe(true);
    }
  });

  test("an uptime bar's height, at every height on Tailwind's spacing scale", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/Common/UI/Components/Graphs/DayUptimeGraph.tsx",
    ]);
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    const defaultTheme: { spacing: Record<string, string> } = require(
      require.resolve("tailwindcss/defaultTheme", {
        paths: [path.resolve(__dirname, "..", "..")],
      }),
    ) as { spacing: Record<string, string> };
    const scale: Array<string> = Object.keys(defaultTheme.spacing).filter(
      (key: string): boolean => {
        return key !== "px";
      },
    );

    expect(scale.length).toBeGreaterThan(30);

    for (const height of scale) {
      expect(built.has(`h-${height}`)).toBe(true);
    }

    // The heights the status page hands it are on the scale.
    const overview: string = fs.readFileSync(
      path.join(
        REPOSITORY_ROOT,
        "packages/App/FeatureSet/StatusPage/src/Pages/Overview/Overview.tsx",
      ),
      "utf8",
    );
    const handed: Array<string> = Array.from(
      overview.matchAll(/uptimeGraphHeight=\{(\d+(?:\.\d+)?)\}/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(handed.length).toBeGreaterThan(0);

    for (const height of handed) {
      expect(built.has(`h-${height}`)).toBe(true);
    }
  });

  test("a locked button's focus ring, for every focus-visible: class the bundle holds", () => {
    const buttonClasses: string =
      "rounded-md px-3 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";
    const built: Set<string> = EsbuildTailwind.getStylesheetCandidates({
      candidates: tokensOf(buttonClasses),
      declared: [],
    });

    expect(
      missingFrom(
        built,
        tokensOf(getInertButtonFocusRingClassName(buttonClasses)),
      ),
    ).toEqual([]);
  });

  test("the event header's rows, buttons and facts, at every width they switch at", () => {
    const file: string =
      "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout.ts";
    const built: Set<string> = classesTheBuildHas([
      file,
      // A locked button's look, spelled out where it is written.
      "packages/Common/UI/Components/Button/ButtonStates.ts",
    ]);
    const tokens: Array<string> = tokensOf(
      EventHeaderLayout.EVENT_HEADER_BUTTON_CLASS_NAME,
      EventHeaderLayout.EVENT_HEADER_LOCKED_WRAPPER_CLASS_NAME,
      EventHeaderLayout.EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME,
      EventHeaderLayout.EVENT_HEADER_SPLIT_CLASS_NAME,
      EventHeaderLayout.EVENT_HEADER_SPLIT_BUTTON_CLASS_NAME,
    );

    for (const width of [
      null,
      ...EventHeaderLayout.EVENT_HEADER_BESIDE_WIDTHS_REM,
    ]) {
      for (const hasMore of [true, false]) {
        tokens.push(
          ...tokensOf(
            ...Object.values(
              EventHeaderLayout.getEventHeaderTopRowClassNames({
                besideWidthRem: width,
                hasMore,
              }),
            ),
          ),
        );
      }
    }

    for (let facts: number = 0; facts <= 24; facts++) {
      tokens.push(
        ...tokensOf(EventHeaderLayout.getEventHeaderFactsClassName(facts)),
      );
    }

    for (const isPrimary of [true, false]) {
      for (const isLocked of [true, false]) {
        tokens.push(
          ...tokensOf(
            EventHeaderLayout.getEventHeaderButtonClassName({
              isPrimary,
              isLocked,
            }),
            EventHeaderLayout.getEventHeaderSplitChevronClassName({
              isPrimary,
              isLocked,
            }),
            EventHeaderLayout.getEventHeaderMoreTriggerClassName(isLocked),
            EventHeaderLayout.getEventHeaderQuietActionClassName({ isLocked }),
          ),
        );
      }
    }

    // The width the actions go beside the pills at is always one of those.
    const widthsSeen: Set<number | null> = new Set<number | null>();

    for (let index: number = 0; index < 60; index++) {
      const width: number | null =
        EventHeaderLayout.getEventHeaderActionsBesideWidth({
          identifier: index % 3 === 0 ? undefined : `INC-${index * 37}`,
          pills: ["Investigating", "Sev ".repeat(1 + (index % 7))],
          hasPillIcon: index % 5 === 0,
          actions: Array.from(
            { length: index % 4 },
            (
              _: unknown,
              n: number,
            ): EventHeaderLayout.EventHeaderActionWidthInput => {
              return {
                label: "Acknowledge ".repeat(1 + ((index + n) % 4)).trim(),
                hasIcon: n % 2 === 0,
                hasMenu: n === 1,
                isSplit: n === 0 && index % 2 === 1,
              };
            },
          ),
          hasMore: index % 2 === 0,
        });

      widthsSeen.add(width);
      expect(
        width === null ||
          EventHeaderLayout.EVENT_HEADER_BESIDE_WIDTHS_REM.includes(width),
      ).toBe(true);
    }

    // The sample reached more than one of the widths, and never beside.
    expect(widthsSeen.size).toBeGreaterThan(3);
    expect(widthsSeen.has(null)).toBe(true);

    expect(missingFrom(built, tokens)).toEqual([]);
  });

  test("the strip of states, a list or side by side, at every width it switches at", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout.ts",
      "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventStateTrack.tsx",
    ]);
    const tokens: Array<string> = [];

    for (const width of [
      null,
      ...EventStateTrack.EVENT_STATE_TRACK_WIDTHS_REM,
    ]) {
      tokens.push(
        ...tokensOf(
          ...Object.values(EventStateTrack.getEventStateTrackClassNames(width)),
        ),
      );

      if (width !== null) {
        // The state's pill, in the top row, goes where the strip says it.
        tokens.push(
          ...tokensOf(EventHeaderLayout.atContainerWidth(width, "hidden")),
        );
      }
    }

    // The width a project's states go side by side at is one of those.
    const widthsSeen: Set<number | null> = new Set<number | null>();

    for (let count: number = 1; count <= 12; count++) {
      for (const name of ["Created", "Investigating", "Wiederhergestellt"]) {
        const width: number | null =
          EventStateTrack.getEventStateTrackAcrossWidth(
            Array.from({ length: count }, (): string => {
              return name;
            }),
          );

        widthsSeen.add(width);
        expect(
          width === null ||
            EventStateTrack.EVENT_STATE_TRACK_WIDTHS_REM.includes(width),
        ).toBe(true);
      }
    }

    expect(widthsSeen.size).toBeGreaterThan(3);
    expect(widthsSeen.has(null)).toBe(true);

    expect(missingFrom(built, tokens)).toEqual([]);
  });

  test("the bands drawn in the event header at its phone width: the AI investigation, a maintenance's publishing notice and the header's skeleton", () => {
    const built: Set<string> = classesTheBuildHas([
      "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout.ts",
      "packages/App/FeatureSet/Dashboard/src/Components/AI/AIInvestigationHeaderStatus.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenancePublishingNotice.tsx",
      "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderSkeleton.tsx",
    ]);

    expect(
      missingFrom(
        built,
        tokensOf(
          AIInvestigationHeaderStatus.AI_HEADER_SUMMARY_HEADING_ROW_CLASS_NAME,
          AIInvestigationHeaderStatus.AI_HEADER_VIEW_REPORT_CLASS_NAME,
          AIInvestigationHeaderStatus.AI_HEADER_PROGRESS_ROW_CLASS_NAME,
          AIInvestigationHeaderStatus.AI_HEADER_VIEW_PROGRESS_CLASS_NAME,
          PublishingNotice.PUBLISHING_NOTICE_ROW_CLASS_NAME,
          PublishingNotice.PUBLISH_NOW_PLACE_CLASS_NAME,
          // EventHeaderSkeleton's button place (SKELETON_BUTTON_CLASS_NAME).
          EventHeaderLayout.atContainerWidth(
            EventHeaderLayout.EVENT_HEADER_PHONE_WIDTH_REM,
            "flex-none",
          ),
        ),
      ),
    ).toEqual([]);

    // Every caller of atContainerWidth is one of those looked at here.
    const callers: Array<string> = [];

    for (const root of listScanRoots(REPOSITORY_ROOT)) {
      for (const file of listSourceFiles(root)) {
        if (fs.readFileSync(file, "utf8").includes("atContainerWidth(")) {
          callers.push(toRelativePath(REPOSITORY_ROOT, file));
        }
      }
    }

    expect(callers.sort()).toEqual(
      [
        "packages/App/FeatureSet/Dashboard/src/Components/AI/AIInvestigationHeaderStatus.tsx",
        "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout.ts",
        "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderSkeleton.tsx",
        "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventStateTrack.tsx",
        "packages/App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel.tsx",
        "packages/App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ScheduledMaintenancePublishingNotice.tsx",
      ].sort(),
    );
  }, 300000);

  test("the lineage graph's second chip: its least width", () => {
    const file: string =
      "packages/App/FeatureSet/Dashboard/src/Components/DataObservability/LineageGraph.tsx";
    const source: string = fs.readFileSync(
      path.join(REPOSITORY_ROOT, file),
      "utf8",
    );
    const least: string | undefined = source.match(
      /LINEAGE_CHIP_LEAST: string = "([^"]+)"/,
    )?.[1];

    expect(least).toBe("4.8em");
    expect(classesTheBuildHas([file]).has(`basis-[${least}]`)).toBe(true);
  });
});
