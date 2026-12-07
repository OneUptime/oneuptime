import { describe, expect, test } from "@jest/globals";
import {
  NetworkTopologyEdge,
  NetworkTopologyNode,
} from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import {
  ALL_NODE_KINDS,
  TopologyNodeView,
  TopologyViewModel,
  buildTopologyViewModel,
} from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyViewModel";
import {
  ENDPOINT_NODE_FILL,
  ENDPOINT_NODE_ICON_COLOR,
  NODE_STATUS_COLORS,
  TopologyLegendEntry,
  buildTopologyLegend,
} from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";
import { TOPOLOGY_DRAWING_STYLE } from "../../FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyDrawing";
import { roleIconItems } from "../../FeatureSet/Dashboard/src/Components/Topology/Export/ExportShapes";
import {
  ExportCircleItem,
  ExportItem,
  ExportPage,
  ExportPathCommand,
  ExportPathItem,
} from "../../FeatureSet/Dashboard/src/Components/Topology/Export/ExportItems";
import {
  NetworkTopologyExportDocument,
  buildNetworkTopologyExportDocument,
} from "../../FeatureSet/Dashboard/src/Components/Topology/Export/NetworkTopologyExportDocument";
import { TextMeasure } from "../../FeatureSet/Dashboard/src/Components/Topology/Export/ExportText";
import {
  ROLE_ICON_DRAWINGS,
  ROLE_ICON_GRID,
  ROLE_ICON_STROKE_WIDTH,
} from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/RoleIconPaths";
import { TopologyPoint } from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/TopologyGraphUtil";

/*
 * A DEVICE ROLE'S ICON, ON THE MAP AND ON PAPER (#12555).
 *
 * A role can carry an icon, drawn inside the shape it already has, so the
 * roles that share a shape - a printer, a kiosk, a till, all endpoint boxes -
 * are told apart without reading every label. Here: what the view model
 * gives the map for it (the icon, its colour, and the interface badge it
 * takes the place of), the legend entry that shows it, and the PDF export's
 * drawing of it - the same lines, at the node, in the colour the map uses.
 */

// A stand-in for the font's metrics: every character the same width.
const measure: TextMeasure = (
  text: string,
  fontSize: number,
  isBold: boolean,
): number => {
  return Array.from(text).length * fontSize * (isBold ? 0.6 : 0.52);
};

function device(
  id: string,
  extra?: Partial<NetworkTopologyNode>,
): NetworkTopologyNode {
  return {
    id: id,
    name: id,
    isManaged: true,
    status: "up",
    kind: "device",
    ...extra,
  };
}

function viewModelOf(nodes: Array<NetworkTopologyNode>): TopologyViewModel {
  const positions: Map<string, TopologyPoint> = new Map<
    string,
    TopologyPoint
  >();
  nodes.forEach((node: NetworkTopologyNode, index: number) => {
    positions.set(node.id, { x: index * 120, y: 0 });
  });
  return buildTopologyViewModel({
    nodes: nodes,
    edges: [],
    positions: positions,
    searchText: "",
    visibleKinds: ALL_NODE_KINDS,
    healthFilterMode: "all",
    focusNodeIds: new Set<string>(),
    selectedNodeId: null,
    selectedEdgeKey: null,
    pinnedNodeIds: new Set<string>(),
  });
}

function viewOf(model: TopologyViewModel, id: string): TopologyNodeView {
  const view: TopologyNodeView | undefined = model.nodes.find(
    (candidate: TopologyNodeView): boolean => {
      return candidate.id === id;
    },
  );
  expect(view).toBeDefined();
  return view!;
}

describe("the view model gives the map a role's icon", () => {
  const model: TopologyViewModel = viewModelOf([
    device("kiosk-1", {
      role: "host",
      roleKey: "kiosk",
      roleLabel: "Kiosk",
      roleShape: "rounded-square",
      roleIcon: "kiosk",
      interfacesUp: 1,
      interfacesDown: 0,
    }),
    device("switch-1", { role: "switch", interfacesUp: 24, interfacesDown: 1 }),
    device("router-down", {
      role: "router",
      roleIcon: "router",
      status: "down",
    }),
    device("peer-1", {
      isManaged: false,
      kind: "unmanaged",
      status: "unknown",
      roleIcon: "server",
    }),
    device("printer-1", {
      isManaged: false,
      kind: "endpoint",
      status: "unknown",
      roleIcon: "printer",
    }),
  ]);

  test("a node stamped with an icon carries it; one without carries none", () => {
    expect(viewOf(model, "kiosk-1").icon).toBe("kiosk");
    expect(viewOf(model, "router-down").icon).toBe("router");
    expect(viewOf(model, "switch-1").icon).toBeUndefined();
  });

  /*
   * The badge and the icon would sit in the same spot, and the counts are
   * still in the tooltip, the drawer, the spoken label and the PDF's table.
   */
  test("the icon takes the place of the interface badge; a node without one keeps its badge", () => {
    expect(viewOf(model, "kiosk-1").badge).toBeUndefined();
    expect(viewOf(model, "switch-1").badge).toBe("24/1");
  });

  test("on a status fill the icon is white, whatever the status", () => {
    expect(viewOf(model, "kiosk-1").iconColor).toBe(
      TOPOLOGY_DRAWING_STYLE.iconOnFillColor,
    );
    expect(viewOf(model, "router-down").iconColor).toBe(
      TOPOLOGY_DRAWING_STYLE.iconOnFillColor,
    );
    expect(TOPOLOGY_DRAWING_STYLE.iconOnFillColor).toBe("#ffffff");
  });

  test("a peer is drawn hollow, so its icon takes the outline's status colour", () => {
    const peer: TopologyNodeView = viewOf(model, "peer-1");
    expect(peer.iconColor).toBe(peer.stroke);
    expect(peer.iconColor).toBe(NODE_STATUS_COLORS.unknown);
  });

  test("an endpoint's light violet takes the dark icon", () => {
    const printer: TopologyNodeView = viewOf(model, "printer-1");
    expect(printer.fill).toBe(ENDPOINT_NODE_FILL);
    expect(printer.iconColor).toBe(ENDPOINT_NODE_ICON_COLOR);
  });

  test("an icon the map has no drawing for is never drawn", () => {
    const stale: TopologyViewModel = viewModelOf([
      device("odd-1", {
        roleIcon: "hologram" as unknown as NetworkDeviceRoleIcon,
        interfacesUp: 3,
        interfacesDown: 0,
      }),
    ]);
    expect(viewOf(stale, "odd-1").icon).toBeUndefined();
    // And so the badge comes back.
    expect(viewOf(stale, "odd-1").badge).toBe("3/0");
  });
});

// WCAG 2.x relative luminance and contrast, for the colours the icon sits on.
function luminanceOf(hex: string): number {
  const channels: Array<number> = [1, 3, 5].map((start: number): number => {
    const value: number = parseInt(hex.slice(start, start + 2), 16) / 255;
    return value <= 0.03928
      ? value / 12.92
      : Math.pow((value + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * channels[0]! + 0.7152 * channels[1]! + 0.0722 * channels[2]!;
}

function contrastOf(first: string, second: string): number {
  const a: number = luminanceOf(first);
  const b: number = luminanceOf(second);
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

function fallbackHexOf(color: string): string {
  const match: RegExpMatchArray | null = color.match(/#[0-9a-fA-F]{6}/);
  expect(match).not.toBeNull();
  return match![0]!.toLowerCase();
}

/*
 * A shape a reader must make out needs 3:1 against what is behind it
 * (WCAG 1.4.11), and an icon is nothing but shape.
 */
describe("the icon reads on the fill it is drawn on", () => {
  test.each([
    ["up", NODE_STATUS_COLORS.up],
    ["down", NODE_STATUS_COLORS.down],
    ["unknown", NODE_STATUS_COLORS.unknown],
  ])(
    "white on a device that is %s reads at 3:1 or better",
    (_status: string, fill: string) => {
      expect(
        contrastOf(TOPOLOGY_DRAWING_STYLE.iconOnFillColor, fallbackHexOf(fill)),
      ).toBeGreaterThanOrEqual(3);
    },
  );

  test("the endpoint's dark icon reads at 4.5:1 or better on its violet", () => {
    expect(
      contrastOf(ENDPOINT_NODE_ICON_COLOR, ENDPOINT_NODE_FILL),
    ).toBeGreaterThanOrEqual(4.5);
  });

  // Why the endpoint does not take white like the rest.
  test("white on the endpoint's violet would not", () => {
    expect(contrastOf("#ffffff", ENDPOINT_NODE_FILL)).toBeLessThan(3);
  });
});

describe("the legend shows each role's icon inside its shape", () => {
  const legend: Array<TopologyLegendEntry> = buildTopologyLegend([
    device("kiosk-1", {
      role: "host",
      roleKey: "kiosk",
      roleLabel: "Kiosk",
      roleShape: "rounded-square",
      roleIcon: "kiosk",
    }),
    device("till-1", {
      role: "host",
      roleKey: "till",
      roleLabel: "Till",
      roleShape: "rounded-square",
      roleIcon: "pos-terminal",
    }),
    device("plain-1", {
      role: "host",
      roleKey: "box",
      roleLabel: "Box",
      roleShape: "rounded-square",
    }),
  ]);

  function entryLabelled(label: string): TopologyLegendEntry {
    const entry: TopologyLegendEntry | undefined = legend.find(
      (candidate: TopologyLegendEntry): boolean => {
        return candidate.group === "Type" && candidate.label === label;
      },
    );
    expect(entry).toBeDefined();
    return entry!;
  }

  test("two roles that share a shape are told apart by their icons", () => {
    expect(entryLabelled("Kiosk")).toMatchObject({
      swatch: "shape",
      shape: "rounded-square",
      icon: "kiosk",
    });
    expect(entryLabelled("Till")).toMatchObject({
      swatch: "shape",
      shape: "rounded-square",
      icon: "pos-terminal",
    });
  });

  test("a role without an icon has no icon in its entry, not an empty one", () => {
    expect(entryLabelled("Box")).not.toHaveProperty("icon");
  });

  test("the fixed entries carry no icon", () => {
    for (const entry of legend) {
      if (entry.group !== "Type") {
        expect(entry.icon).toBeUndefined();
      }
    }
  });
});

describe("roleIconItems: the icon on paper", () => {
  const SIZE: number = 12;
  const CX: number = 100;
  const CY: number = 50;

  function pathOf(items: Array<ExportItem>): ExportPathItem {
    const path: ExportItem | undefined = items.find(
      (item: ExportItem): boolean => {
        return item.type === "path";
      },
    );
    expect(path).toBeDefined();
    return path as ExportPathItem;
  }

  function dotsOf(items: Array<ExportItem>): Array<ExportCircleItem> {
    return items.filter((item: ExportItem): item is ExportCircleItem => {
      return item.type === "circle";
    });
  }

  test.each(
    NETWORK_DEVICE_ROLE_ICONS.map((icon: NetworkDeviceRoleIcon) => {
      return [icon];
    }),
  )(
    "%s: one open stroked path, round-ended, in the square it was given",
    (icon: NetworkDeviceRoleIcon) => {
      const items: Array<ExportItem> = roleIconItems(
        `node-icon:${icon}`,
        icon,
        CX,
        CY,
        SIZE,
        "#ffffff",
      );
      const path: ExportPathItem = pathOf(items);

      expect(path.tag).toBe(`node-icon:${icon}`);
      expect(path.closed).toBe(false);
      expect(path.roundCaps).toBe(true);
      expect(path.fill).toBeUndefined();
      expect(path.stroke).toEqual({
        color: "#ffffff",
        width: (ROLE_ICON_STROKE_WIDTH * SIZE) / ROLE_ICON_GRID,
      });

      // Only the operators the PDF painter draws, starting with a move.
      expect(path.commands[0]!.op).toBe("m");
      for (const command of path.commands as Array<ExportPathCommand>) {
        expect(["m", "l", "c"]).toContain(command.op);
        for (let index: number = 0; index < command.points.length; index++) {
          const value: number = command.points[index]!;
          const centre: number = index % 2 === 0 ? CX : CY;
          expect(Math.abs(value - centre)).toBeLessThanOrEqual(SIZE / 2 + 1e-9);
        }
      }

      // One move per line the drawing starts, so no line runs into the next.
      const moves: number = path.commands.filter(
        (command: ExportPathCommand): boolean => {
          return command.op === "m";
        },
      ).length;
      expect(moves).toBe(
        ROLE_ICON_DRAWINGS[icon].commands.filter(
          (command: { op: string }): boolean => {
            return command.op === "M";
          },
        ).length,
      );
    },
  );

  test("a line that closes partway goes back to where it started", () => {
    // The first icon whose drawing closes a line before it ends.
    const icon: NetworkDeviceRoleIcon | undefined =
      NETWORK_DEVICE_ROLE_ICONS.find((candidate: NetworkDeviceRoleIcon) => {
        return ROLE_ICON_DRAWINGS[candidate].commands.some(
          (command: { op: string }): boolean => {
            return command.op === "Z";
          },
        );
      });
    expect(icon).toBeDefined();

    const commands: ReadonlyArray<{
      op: string;
      x?: number;
      y?: number;
    }> = ROLE_ICON_DRAWINGS[icon!].commands as ReadonlyArray<{
      op: string;
      x?: number;
      y?: number;
    }>;
    const closeAt: number = commands.findIndex((command: { op: string }) => {
      return command.op === "Z";
    });
    let startAt: number = closeAt;
    while (commands[startAt]!.op !== "M") {
      startAt--;
    }

    const path: ExportPathItem = pathOf(
      roleIconItems("t", icon!, 0, 0, ROLE_ICON_GRID, "#000000"),
    );
    // At the grid's own size, centred on 0: a point is its grid value - 12.
    const half: number = ROLE_ICON_GRID / 2;
    expect(path.commands[closeAt]).toEqual({
      op: "l",
      points: [commands[startAt]!.x! - half, commands[startAt]!.y! - half],
    });
  });

  test("each dot is a filled circle in the icon's colour, scaled with it", () => {
    const icon: NetworkDeviceRoleIcon | undefined =
      NETWORK_DEVICE_ROLE_ICONS.find((candidate: NetworkDeviceRoleIcon) => {
        return ROLE_ICON_DRAWINGS[candidate].dots.length > 0;
      });
    expect(icon).toBeDefined();

    const dots: Array<ExportCircleItem> = dotsOf(
      roleIconItems("legend:x", icon!, CX, CY, SIZE, "#16a34a"),
    );
    expect(dots).toHaveLength(ROLE_ICON_DRAWINGS[icon!].dots.length);
    dots.forEach((dot: ExportCircleItem, index: number) => {
      const source: { cx: number; cy: number; r: number } =
        ROLE_ICON_DRAWINGS[icon!].dots[index]!;
      const unit: number = SIZE / ROLE_ICON_GRID;
      expect(dot.tag).toBe("legend:x:dot");
      expect(dot.fill).toBe("#16a34a");
      expect(dot.stroke).toBeUndefined();
      expect(dot.cx).toBeCloseTo(CX - SIZE / 2 + source.cx * unit, 9);
      expect(dot.cy).toBeCloseTo(CY - SIZE / 2 + source.cy * unit, 9);
      expect(dot.r).toBeCloseTo(source.r * unit, 9);
    });
  });

  test("the drawing scales with the square: twice the size, twice as far from the centre", () => {
    const small: ExportPathItem = pathOf(
      roleIconItems("s", "router", 0, 0, 10, "#000000"),
    );
    const large: ExportPathItem = pathOf(
      roleIconItems("l", "router", 0, 0, 20, "#000000"),
    );
    small.commands.forEach((command: ExportPathCommand, index: number) => {
      command.points.forEach((value: number, pointIndex: number) => {
        expect(large.commands[index]!.points[pointIndex]).toBeCloseTo(
          value * 2,
          9,
        );
      });
    });
    expect(large.stroke!.width).toBeCloseTo(small.stroke!.width * 2, 9);
  });
});

describe("the PDF export draws the icon where the map does", () => {
  const NODES: Array<NetworkTopologyNode> = [
    device("r1", {
      name: "Store edge router",
      role: "router",
      roleIcon: "router",
      interfacesUp: 4,
      interfacesDown: 0,
    }),
    device("sw1", {
      name: "Core switch",
      role: "switch",
      interfacesUp: 22,
      interfacesDown: 2,
    }),
    device("k1", {
      name: "Lobby kiosk",
      role: "host",
      roleKey: "kiosk",
      roleLabel: "Kiosk",
      roleShape: "rounded-square",
      roleIcon: "kiosk",
      status: "down",
    }),
  ];
  const EDGES: Array<NetworkTopologyEdge> = [
    { fromNodeId: "r1", toNodeId: "sw1", protocols: ["lldp"] },
    { fromNodeId: "sw1", toNodeId: "k1", protocols: ["lldp"] },
  ];

  const document: NetworkTopologyExportDocument =
    buildNetworkTopologyExportDocument(
      {
        topology: { nodes: NODES, edges: EDGES },
        layoutMode: "force",
        positionOverrides: new Map<string, TopologyPoint>(),
        searchText: "",
        visibleKinds: ALL_NODE_KINDS,
        healthFilterMode: "all",
        projectName: "Acme Retail",
        scopeNames: ["Store 1042"],
        exportedAtText: "Oct 10, 2026, 14:32 CEST",
      },
      measure,
    );
  const page: ExportPage = document.pages[0]!;

  function tagged(prefix: string): Array<ExportItem> {
    return page.items.filter((item: ExportItem): boolean => {
      return item.tag === prefix || item.tag.startsWith(`${prefix}:`);
    });
  }

  function extentOf(items: Array<ExportItem>): {
    minX: number;
    minY: number;
    maxX: number;
    maxY: number;
  } {
    const xs: Array<number> = [];
    const ys: Array<number> = [];
    for (const item of items) {
      if (item.type === "path") {
        for (const command of item.commands) {
          for (let index: number = 0; index < command.points.length; index++) {
            (index % 2 === 0 ? xs : ys).push(command.points[index]!);
          }
        }
      } else if (item.type === "circle") {
        xs.push(item.cx - item.r, item.cx + item.r);
        ys.push(item.cy - item.r, item.cy + item.r);
      } else if (item.type === "rect") {
        xs.push(item.x, item.x + item.width);
        ys.push(item.y, item.y + item.height);
      }
    }
    return {
      minX: Math.min(...xs),
      minY: Math.min(...ys),
      maxX: Math.max(...xs),
      maxY: Math.max(...ys),
    };
  }

  test("a node with an icon has it drawn, in white on its fill; one without has none", () => {
    const routerIcon: Array<ExportItem> = tagged("node-icon:r1");
    expect(routerIcon.length).toBeGreaterThan(0);
    const routerPath: ExportPathItem = routerIcon.find(
      (item: ExportItem): boolean => {
        return item.type === "path";
      },
    ) as ExportPathItem;
    expect(routerPath.stroke!.color).toBe("#ffffff");
    expect(routerPath.roundCaps).toBe(true);

    expect(tagged("node-icon:k1").length).toBeGreaterThan(0);
    expect(tagged("node-icon:sw1")).toHaveLength(0);
  });

  test("the icon sits inside its node's shape", () => {
    for (const id of ["r1", "k1"]) {
      const icon: ReturnType<typeof extentOf> = extentOf(
        tagged(`node-icon:${id}`),
      );
      const shape: ReturnType<typeof extentOf> = extentOf(
        tagged(`node-shape:${id}`),
      );
      expect(icon.minX).toBeGreaterThan(shape.minX);
      expect(icon.minY).toBeGreaterThan(shape.minY);
      expect(icon.maxX).toBeLessThan(shape.maxX);
      expect(icon.maxY).toBeLessThan(shape.maxY);
    }
  });

  test("the icon is drawn over its shape, never under it", () => {
    const tags: Array<string> = page.items.map((item: ExportItem): string => {
      return item.tag;
    });
    expect(tags.indexOf("node-icon:r1")).toBeGreaterThan(
      tags.lastIndexOf("node-shape:r1"),
    );
  });

  test("a node with an icon prints no interface badge over it; one without keeps its badge", () => {
    expect(tagged("node-badge:r1")).toHaveLength(0);
    expect(tagged("node-badge:sw1").length).toBeGreaterThan(0);
  });

  test("the legend draws the kiosk role's shape with its icon in it", () => {
    const swatch: Array<ExportItem> = page.items.filter(
      (item: ExportItem): boolean => {
        return item.tag.startsWith("legend-swatch:Type:Kiosk");
      },
    );
    const icon: Array<ExportItem> = swatch.filter((item: ExportItem) => {
      return item.tag.endsWith(":icon") || item.tag.endsWith(":icon:dot");
    });
    expect(icon.length).toBeGreaterThan(0);
    expect(swatch.length).toBeGreaterThan(icon.length);

    const iconExtent: ReturnType<typeof extentOf> = extentOf(icon);
    const shapeExtent: ReturnType<typeof extentOf> = extentOf(
      swatch.filter((item: ExportItem): boolean => {
        return !icon.includes(item);
      }),
    );
    expect(iconExtent.minX).toBeGreaterThan(shapeExtent.minX);
    expect(iconExtent.maxX).toBeLessThan(shapeExtent.maxX);
    expect(iconExtent.minY).toBeGreaterThan(shapeExtent.minY);
    expect(iconExtent.maxY).toBeLessThan(shapeExtent.maxY);
  });

  test("the switch role, which has no icon here, has a legend swatch without one", () => {
    const swatch: Array<ExportItem> = page.items.filter(
      (item: ExportItem): boolean => {
        return item.tag.startsWith("legend-swatch:Type:Switch");
      },
    );
    expect(swatch.length).toBeGreaterThan(0);
    expect(
      swatch.some((item: ExportItem): boolean => {
        return item.tag.includes(":icon");
      }),
    ).toBe(false);
  });
});
