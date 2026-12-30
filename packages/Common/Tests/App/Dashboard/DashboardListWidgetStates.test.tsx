// UX rule: Docs/ux/README.md#cards-and-the-look-of-a-page
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import { cleanup, waitFor } from "@testing-library/react";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * HOW A ROW IS, IN A LIST WIDGET, CAN BE READ WHATEVER ITS COLOR (#22104).
 *
 * A monitor's or a site's status, an incident's state and a severity have a
 * color made for a dot and a tile, and most often one a person picked. Six
 * lists wrote a word in it as well, 10px small: "Degraded" in the yellow of
 * a new project reads at 1.6:1 on a white card, "Operational" in its green
 * at 2.6:1, where words need 4.5:1. An incident's state always was a dot in
 * its color with its name in gray beside it, and so is every one of them
 * now. A severity is the chip its own page draws it in, whose words are gray
 * too.
 *
 * Each of these lists is drawn here on a board with rows in a pale yellow,
 * and the guard below reads the source of every list widget, so that the
 * next column cannot write its words in a color made for a dot.
 */

type ListRequest = { query: unknown; limit: number };
type ListResponse = { data: Array<Record<string, unknown>>; count: number };

const listMock: Mock<(request: ListRequest) => Promise<ListResponse>> =
  jest.fn<(request: ListRequest) => Promise<ListResponse>>();
const analyticsListMock: Mock<(request: ListRequest) => Promise<ListResponse>> =
  jest.fn<(request: ListRequest) => Promise<ListResponse>>();

// Lazy dereference: jest.mock factories are hoisted above these assignments.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (request: ListRequest) => {
        return listMock(request);
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (request: ListRequest) => {
        return analyticsListMock(request);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("44444444-4444-4444-8444-444444444444");
      },
    },
  };
});

import { Yellow } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import {
  getContrastRatio,
  parseColor,
} from "../../../UI/Components/Pill/PillColors";
import {
  PREVIEW_WIDGET_ID,
  PreviewResizeObserver,
  boardCard,
  drawWidgetOnBoard,
} from "./WidgetPreviewHarness";

// What a new project's degraded status and its minor incidents are colored.
const PALE: string = Yellow.toString();

const LIST_ROW: Record<string, unknown> = {
  _id: ObjectID.generate().toString(),
  name: "Milwaukee",
  title: "Milwaukee",
  createdAt: "2026-11-10T10:00:00.000Z",
  monitorType: "API",
  currentMonitorStatus: { name: "Degraded", color: PALE },
  currentIncidentState: { name: "Acknowledged", color: PALE },
  incidentSeverity: { name: "Minor Incident", color: PALE },
  currentAlertState: { name: "Acknowledged", color: PALE },
  alertSeverity: { name: "Low", color: PALE },
  sloStatus: SloStatus.AtRisk,
  networkSiteType: { name: "Store" },
  latitude: 43.04,
  longitude: -87.91,
};

const EVENT_ROW: Record<string, unknown> = {
  time: "2026-11-10T10:00:00.000Z",
  severityName: "Medium",
  className: "Authentication",
  message: "Milwaukee",
  principalHost: "till-4",
};

interface StateCase {
  type: DashboardComponentType;
  // The words that say how the row is, and the color of the dot beside them.
  words: string;
  color: string;
}

const STATES: Array<StateCase> = [
  { type: DashboardComponentType.NetworkMap, words: "Degraded", color: PALE },
  { type: DashboardComponentType.MonitorList, words: "Degraded", color: PALE },
  { type: DashboardComponentType.SloList, words: "At Risk", color: PALE },
  {
    type: DashboardComponentType.SecurityEventsList,
    words: "Medium",
    color: "#d97706",
  },
  {
    type: DashboardComponentType.IncidentList,
    words: "Acknowledged",
    color: PALE,
  },
  {
    type: DashboardComponentType.IncidentList,
    words: "Minor Incident",
    color: PALE,
  },
  {
    type: DashboardComponentType.AlertList,
    words: "Acknowledged",
    color: PALE,
  },
  { type: DashboardComponentType.AlertList, words: "Low", color: PALE },
];

// The grays text is written in, darkest last: 4.8:1 on white and up.
const READABLE_GRAY_REGEX: RegExp = /\btext-gray-(500|600|700|800|900)\b/;

function componentOf(type: DashboardComponentType): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: PREVIEW_WIDGET_ID,
    componentType: type,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 8,
    heightInDashboardUnits: 6,
    minWidthInDashboardUnits: 4,
    minHeightInDashboardUnits: 3,
    arguments: { viewMode: "list" },
  } as unknown as DashboardBaseComponent;
}

// The cell a word is in, and the element that writes it.
function wordsIn(
  card: HTMLElement,
  words: string,
): { element: HTMLElement; cell: HTMLElement } {
  const element: HTMLElement | undefined = Array.from(
    card.querySelectorAll<HTMLElement>("td *"),
  ).find((node: HTMLElement): boolean => {
    return node.children.length === 0 && node.textContent === words;
  });

  expect(element).toBeDefined();

  return { element: element!, cell: element!.closest("td")! };
}

// The words' own color: set on them or on what they are drawn in, up to their cell.
function colorsOf(element: HTMLElement, cell: HTMLElement): Array<string> {
  const colors: Array<string> = [];

  for (
    let node: HTMLElement | null = element;
    node && node !== cell.parentElement;
    node = node.parentElement
  ) {
    if (node.style.color) {
      colors.push(node.style.color);
    }
  }

  return colors;
}

function nearestGray(element: HTMLElement, cell: HTMLElement): string {
  for (
    let node: HTMLElement | null = element;
    node && node !== cell.parentElement;
    node = node.parentElement
  ) {
    const gray: RegExpMatchArray | null =
      node.className.match(READABLE_GRAY_REGEX);

    if (gray) {
      return gray[0]!;
    }
  }

  return "";
}

function hasDotOf(cell: HTMLElement, color: string): boolean {
  const { red, green, blue } = Color.colorToRgb(Color.fromString(color));

  return Array.from(cell.querySelectorAll<HTMLElement>("span")).some(
    (node: HTMLElement): boolean => {
      return (
        node.children.length === 0 &&
        node.textContent === "" &&
        node.style.backgroundColor === `rgb(${red}, ${green}, ${blue})`
      );
    },
  );
}

beforeAll(() => {
  Object.defineProperty(window, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: PreviewResizeObserver,
  });
});

beforeEach(() => {
  listMock.mockResolvedValue({ data: [LIST_ROW], count: 1 });
  analyticsListMock.mockResolvedValue({ data: [EVENT_ROW], count: 1 });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("how a row is", () => {
  test("a color picked for a dot is no color for words", () => {
    // Text needs 4.5:1 (Docs/ux/README.md).
    expect(
      getContrastRatio(parseColor(PALE)!, { red: 255, green: 255, blue: 255 }),
    ).toBeLessThan(2);
  });

  test.each(
    STATES.map((state: StateCase): [string, string, StateCase] => {
      return [state.type, state.words, state];
    }),
  )(
    "%s: %s is a dot in its color, with the word in gray beside it",
    async (_type: string, words: string, state: StateCase) => {
      drawWidgetOnBoard(componentOf(state.type));

      // The first one waits for its widget's file, which a busy machine compiles slowly.
      await waitFor(
        () => {
          expect(boardCard()).toHaveTextContent(words);
        },
        { timeout: 30000 },
      );

      const { element, cell } = wordsIn(boardCard(), words);

      expect(colorsOf(element, cell)).toEqual([]);
      expect(nearestGray(element, cell)).not.toBe("");
      expect(hasDotOf(cell, state.color)).toBe(true);
    },
    40000,
  );
});

/*
 * THE GUARD: A LIST WIDGET WRITES NO WORDS IN A COLOR MADE FOR A DOT.
 *
 * The other lists' states - a pod's phase, a node's, a guest's - have words
 * in a shade of the theme's, made for text and swapped with it:
 * var(--ou-success-text), kept as a state's `textColor`. So a color on a
 * list's words says that it is one, by its name or by itself.
 */
describe("the color of a list widget's words", () => {
  const COMPONENTS_DIR: string = path.resolve(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components",
  );

  const LIST_WIDGET_FILE_REGEX: RegExp =
    /^Dashboard(\w*ListComponent|NetworkMapComponent)\.tsx$/;
  // Where the lists keep their states' colors: beside them, or in a file of their data.
  const WIDGET_DATA_FILE_REGEX: RegExp = /WidgetData\.ts$/;
  const TEXT_SHADE_REGEX: RegExp = /text|var\(--ou-/i;

  const files: Array<string> = fs
    .readdirSync(COMPONENTS_DIR)
    .filter((file: string): boolean => {
      return LIST_WIDGET_FILE_REGEX.test(file);
    });

  function sourceOf(file: string): ts.SourceFile {
    return ts.createSourceFile(
      file,
      fs.readFileSync(path.join(COMPONENTS_DIR, file), "utf8"),
      ts.ScriptTarget.Latest,
      true,
      file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
    );
  }

  function visit(node: ts.Node, each: (node: ts.Node) => void): void {
    each(node);
    node.forEachChild((child: ts.Node): void => {
      visit(child, each);
    });
  }

  // Each `color` in a style={{ ... }}, and each getStatusTextProps: the color as picked, on the light page.
  function wordsInDotColors(source: ts.SourceFile): Array<string> {
    const found: Array<string> = [];
    const add: (node: ts.Node) => void = (node: ts.Node): void => {
      const line: number =
        source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;

      found.push(`${source.fileName}:${line}: ${node.getText(source)}`);
    };

    visit(source, (node: ts.Node): void => {
      if (
        ts.isCallExpression(node) &&
        node.expression.getText(source) === "getStatusTextProps"
      ) {
        add(node);
      }

      if (!ts.isJsxAttribute(node) || node.name.getText(source) !== "style") {
        return;
      }

      visit(node, (part: ts.Node): void => {
        if (
          ts.isPropertyAssignment(part) &&
          part.name.getText(source) === "color" &&
          !TEXT_SHADE_REGEX.test(part.initializer.getText(source))
        ) {
          add(part);
        }
      });
    });

    return found;
  }

  test("is a shade made for text, in every one of them", () => {
    // Every list widget: a folder read wrong would find nothing to check.
    expect(files.length).toBeGreaterThanOrEqual(30);
    expect(
      files.flatMap((file: string): Array<string> => {
        return wordsInDotColors(sourceOf(file));
      }),
    ).toEqual([]);
  });

  test("a shade called one for text is the theme's, never a color of its own", () => {
    const own: Array<string> = [];

    for (const file of [
      ...files,
      ...fs.readdirSync(COMPONENTS_DIR).filter((name: string): boolean => {
        return WIDGET_DATA_FILE_REGEX.test(name);
      }),
    ]) {
      const source: ts.SourceFile = sourceOf(file);

      visit(source, (node: ts.Node): void => {
        if (
          ts.isPropertyAssignment(node) &&
          node.name.getText(source) === "textColor" &&
          ts.isStringLiteral(node.initializer) &&
          !node.initializer.text.startsWith("var(--ou-")
        ) {
          own.push(`${file}: ${node.getText(source)}`);
        }
      });
    }

    expect(own).toEqual([]);
  });

  test("the guard finds a word in a dot's color, and lets a text shade be", () => {
    const found: Array<string> = wordsInDotColors(
      ts.createSourceFile(
        "Example.tsx",
        `const A = <span style={{ color: dotColor }}>Degraded</span>;
         const B = <span {...getStatusTextProps(statusColor)}>Degraded</span>;
         const C = <span style={{ color: state.textColor }}>Degraded</span>;
         const D = <span style={{ backgroundColor: dotColor }}></span>;
         const E = <span style={{ color: up ? "var(--ou-success-text, #047857)" : "var(--ou-text-muted, #6b7280)" }}>Up</span>;`,
        ts.ScriptTarget.Latest,
        true,
        ts.ScriptKind.TSX,
      ),
    );

    expect(found).toEqual([
      "Example.tsx:1: color: dotColor",
      "Example.tsx:2: getStatusTextProps(statusColor)",
    ]);
  });
});
