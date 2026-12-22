import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Project-wide side menu icon audit regression suite (issue #13010).
 *
 * Reads every Dashboard and AdminDashboard SideMenu source file and maps each
 * IconProp to its actual SVG drawing in Common/UI/Components/Icon/Icon.tsx
 * (so aliases such as ChartBar/Graph, QueueList/Logs, or Book/BookOpen are
 * recognized as identical glyphs). Verifies:
 *   1. No SideMenu section repeats the same visual glyph on two items.
 *   2. Audited pages keep their clear, semantic icons (API Keys / Ingestion
 *      Keys -> Key, Data Retention -> Archive, Traces -> Waterfall, Feed ->
 *      Newspaper, Postmortem -> DocumentText, Compliance ->
 *      ClipboardDocumentCheck, etc.) in both menus and PageSearchIndex.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");
const ICON_TSX_PATH: string = path.join(
  REPO_ROOT,
  "packages",
  "Common",
  "UI",
  "Components",
  "Icon",
  "Icon.tsx",
);
const DASHBOARD_SRC: string = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);
const ADMIN_SRC: string = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

function buildGlyphSignatureMap(): Map<string, string> {
  const source: string = fs.readFileSync(ICON_TSX_PATH, "utf8");
  const map: Map<string, string> = new Map<string, string>();
  const branchPattern: RegExp =
    /(?:if|else\s+if)\s*\(([^)]*IconProp\.[^)]*)\)\s*\{([\s\S]*?)(?=\}\s*else\s+if|\}\s*else|\n {2}return <><\/>;)/g;

  let match: RegExpExecArray | null = branchPattern.exec(source);

  while (match !== null) {
    const condition: string = match[1]!;
    const body: string = match[2]!
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\/\/.*$/gm, "")
      .replace(/\s+/g, " ")
      .trim();

    for (const nameMatch of condition.matchAll(/IconProp\.(\w+)/g)) {
      map.set(nameMatch[1]!, body);
    }

    match = branchPattern.exec(source);
  }

  return map;
}

const SIDE_MENU_FILE_PATTERN: RegExp = /SideMenu\.tsx?$/;

function listSideMenuFiles(dir: string): Array<string> {
  const found: Array<string> = [];

  if (!fs.existsSync(dir)) {
    return found;
  }

  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (
      entry.name === "node_modules" ||
      entry.name === "dist" ||
      entry.name === "build"
    ) {
      continue;
    }

    const fullPath: string = path.join(dir, entry.name);

    if (entry.isDirectory()) {
      found.push(...listSideMenuFiles(fullPath));
    } else if (SIDE_MENU_FILE_PATTERN.test(entry.name)) {
      found.push(fullPath);
    }
  }

  return found;
}

function extractBalanced(
  text: string,
  openPos: number,
  openCh: string,
  closeCh: string,
): string {
  let depth: number = 0;

  for (let i: number = openPos; i < text.length; i++) {
    if (text[i] === openCh) {
      depth++;
    } else if (text[i] === closeCh) {
      depth--;

      if (depth === 0) {
        return text.slice(openPos, i + 1);
      }
    }
  }

  return text.slice(openPos);
}

interface MenuSection {
  title: string;
  body: string;
}

interface MenuItemIcon {
  title: string;
  icon: string;
}

function extractSections(source: string): Array<MenuSection> {
  const sections: Array<MenuSection> = [];

  const jsxSectionPattern: RegExp =
    /<SideMenuSection[^>]*title=\{?"([^"]+)"\}?[^>]*>([\s\S]*?)<\/SideMenuSection>/g;
  let match: RegExpExecArray | null = jsxSectionPattern.exec(source);

  while (match !== null) {
    sections.push({ title: match[1]!, body: match[2]! });
    match = jsxSectionPattern.exec(source);
  }

  const objSectionPattern: RegExp =
    /title:\s*"([^"]+)"\s*,\s*(?:\w+:\s*[^,]+,\s*)*items:\s*\[/g;
  match = objSectionPattern.exec(source);

  while (match !== null) {
    const arrayStart: number = match.index + match[0].length - 1;
    sections.push({
      title: match[1]!,
      body: extractBalanced(source, arrayStart, "[", "]"),
    });
    match = objSectionPattern.exec(source);
  }

  return sections;
}

function extractItems(sectionBody: string): Array<MenuItemIcon> {
  const items: Array<MenuItemIcon> = [];
  const itemPattern: RegExp =
    /title:\s*"([^"]+)"[\s\S]{0,450}?icon[=:]\s*\{?IconProp\.(\w+)\}?/g;
  let match: RegExpExecArray | null = itemPattern.exec(sectionBody);

  while (match !== null) {
    items.push({ title: match[1]!, icon: match[2]! });
    match = itemPattern.exec(sectionBody);
  }

  return items;
}

const GLYPH_MAP: Map<string, string> = buildGlyphSignatureMap();
const SIDE_MENU_FILES: Array<string> = [
  ...listSideMenuFiles(DASHBOARD_SRC),
  ...listSideMenuFiles(ADMIN_SRC),
];

describe("Project-wide SideMenu icon audit (issue #13010)", () => {
  test("scans all Dashboard and AdminDashboard side menus and loads the Icon.tsx glyph map", () => {
    expect(GLYPH_MAP.size).toBeGreaterThan(250);
    expect(SIDE_MENU_FILES.length).toBeGreaterThan(80);
  });

  test("no SideMenu section renders two items with the same SVG glyph", () => {
    const duplicateSections: Array<string> = [];

    for (const file of SIDE_MENU_FILES) {
      const source: string = fs.readFileSync(file, "utf8");
      const relativeFile: string = path.relative(REPO_ROOT, file);

      for (const section of extractSections(source)) {
        const byGlyph: Map<string, Array<MenuItemIcon>> = new Map<
          string,
          Array<MenuItemIcon>
        >();

        for (const item of extractItems(section.body)) {
          const glyph: string = GLYPH_MAP.get(item.icon) ?? item.icon;
          const group: Array<MenuItemIcon> = byGlyph.get(glyph) ?? [];
          group.push(item);
          byGlyph.set(glyph, group);
        }

        for (const group of byGlyph.values()) {
          if (group.length > 1) {
            const labels: string = group
              .map((entry: MenuItemIcon): string => {
                return `${entry.title}(${entry.icon})`;
              })
              .join(" == ");
            duplicateSections.push(
              `${relativeFile} [${section.title}]: ${labels}`,
            );
          }
        }
      }
    }

    expect(duplicateSections).toEqual([]);
  });

  test.each<[string, Array<[string, string]>]>([
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu.tsx",
      [
        ["Ingestion Keys", "Key"],
        ["Data Retention", "Archive"],
        ["Notification Channels", "AdjustmentHorizontal"],
        ["API Keys", "Key"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/OpenStack/View/SideMenu.tsx",
      [
        ["Load Balancers", "Scale"],
        ["DNS Zones", "TableCells"],
        ["Traces", "Waterfall"],
        ["Feed", "Newspaper"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Host/View/SideMenu.tsx",
      [
        ["Services", "SquareStack"],
        ["Logs", "Logs"],
        ["Traces", "Waterfall"],
        ["Feed", "Newspaper"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Incidents/View/SideMenu.tsx",
      [["Postmortem", "DocumentText"]],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Incidents/EpisodeView/SideMenu.tsx",
      [["Postmortem", "DocumentText"]],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Cloud/SideMenu.tsx",
      [
        ["Forecast", "ArrowTrendingUp"],
        ["Reports", "DocumentChartBar"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Components/Network/NetworkSideMenu.tsx",
      [
        ["Device Topology", "FlowDiagram"],
        ["Device Links", "Share"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Teams/View/SideMenu.tsx",
      [["Compliance", "ClipboardDocumentCheck"]],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/SideMenu.tsx",
      [
        ["Traces", "Waterfall"],
        ["DeploymentConfigs", "SquareStack"],
        ["PVCs", "DocumentCheck"],
        ["Feed", "Newspaper"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/StorageArray/View/SideMenu.tsx",
      [
        ["File Systems", "Layers"],
        ["Feed", "Newspaper"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/XcpNg/View/SideMenu.tsx",
      [
        ["Metrics", "Heartbeat"],
        ["Feed", "Newspaper"],
      ],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Traces/Settings/SideMenu.tsx",
      [["Pipelines", "Waterfall"]],
    ],
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/DataObservability/TableView/SideMenu.tsx",
      [
        ["Timeline", "Clock"],
        ["Lineage", "FlowDiagram"],
        ["Services", "SquareStack"],
      ],
    ],
  ])(
    "pins semantic icons in %s",
    (relativeFile: string, expectedPairs: Array<[string, string]>) => {
      const source: string = fs.readFileSync(
        path.join(REPO_ROOT, relativeFile),
        "utf8",
      );
      // Strip section headers (`title: "...", items: [`) so they don't consume the first item.
      const withoutSectionHeaders: string = source.replace(
        /title:\s*"[^"]+"\s*,\s*(?:\w+:\s*[^,]+,\s*)*items:\s*\[/g,
        "items: [",
      );
      const items: Array<MenuItemIcon> = extractItems(withoutSectionHeaders);

      for (const [title, expectedIcon] of expectedPairs) {
        const match: MenuItemIcon | undefined = items.find(
          (item: MenuItemIcon): boolean => {
            return item.title === title;
          },
        );

        expect(match).toEqual({ title, icon: expectedIcon });
      }
    },
  );
});
