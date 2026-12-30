// UX rule: Docs/ux/README.md#side-menus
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
 *   1. No side menu has two entries with the same visual glyph, in any two of
 *      its sections (#22184). SideMenuIconsGuard draws the menus and sees
 *      what they put together from elsewhere; this reads what a drawn menu
 *      leaves out: the entries that only some records have (OpenStack's
 *      Shares, a Windows host's Services).
 *   2. Audited pages keep their clear, semantic icons (API Keys -> Key, Data
 *      Retention -> Archive, Traces -> Waterfall, Feed -> Newspaper,
 *      Postmortem -> DocumentText, Compliance -> ClipboardDocumentCheck,
 *      etc.).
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

interface MenuItemIcon {
  title: string;
  icon: string;
}

/*
 * An entry's title and its icon, with no other title between them: an entry
 * whose icon is its component's own (Recommendations) is not given the next
 * one's.
 */
const MENU_ENTRY_PATTERN: RegExp =
  /title[:=]\s*\{?"([^"]+)"(?:(?!title[:=])[\s\S])*?icon[:=]\s*\{?IconProp\.(\w+)/g;

function extractItems(source: string): Array<MenuItemIcon> {
  return Array.from(source.matchAll(MENU_ENTRY_PATTERN)).map(
    (match: RegExpMatchArray): MenuItemIcon => {
      return { title: match[1]!, icon: match[2]! };
    },
  );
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

  test("reads the entries of a menu, those that only some records have too", () => {
    const titlesOf: (relativeFile: string) => Array<string> = (
      relativeFile: string,
    ): Array<string> => {
      return extractItems(
        fs.readFileSync(path.join(DASHBOARD_SRC, relativeFile), "utf8"),
      ).map((item: MenuItemIcon): string => {
        return item.title;
      });
    };

    expect(titlesOf("Pages/OpenStack/View/SideMenu.tsx")).toEqual(
      expect.arrayContaining(["Overview", "Subnets", "Shares", "Stacks"]),
    );
    expect(titlesOf("Pages/Host/View/SideMenu.tsx")).toEqual(
      expect.arrayContaining(["Processes", "Services", "Systemd Units"]),
    );
  });

  test("no side menu has two entries with the same SVG glyph", () => {
    const duplicates: Array<string> = [];

    for (const file of SIDE_MENU_FILES) {
      const byGlyph: Map<string, MenuItemIcon> = new Map<
        string,
        MenuItemIcon
      >();

      for (const item of extractItems(fs.readFileSync(file, "utf8"))) {
        const glyph: string = GLYPH_MAP.get(item.icon) ?? item.icon;
        const other: MenuItemIcon | undefined = byGlyph.get(glyph);

        // A menu written in two versions (a store's) names an entry in both.
        if (other && other.title !== item.title) {
          duplicates.push(
            `${path.relative(REPO_ROOT, file)}: ${other.title}(${other.icon}) == ${item.title}(${item.icon})`,
          );
        }

        byGlyph.set(glyph, item);
      }
    }

    expect(duplicates).toEqual([]);
  });

  test.each<[string, Array<[string, string]>]>([
    [
      "packages/App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu.tsx",
      [
        ["Ingestion Keys", "CloudArrowUp"],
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
      const items: Array<MenuItemIcon> = extractItems(source);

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
