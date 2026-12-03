import { describe, expect, test } from "@jest/globals";
import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import { NetworkTopologyNode } from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import {
  ROLE_ICON_DRAWINGS,
  ROLE_ICON_GRID,
  ROLE_ICON_STROKE_WIDTH,
  RoleIconCommand,
  RoleIconDot,
  RoleIconDrawing,
  normalizeRoleIconPath,
  roleIconPathDataFor,
} from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/RoleIconPaths";
import {
  DEVICE_NODE_BASE_RADIUS,
  ENDPOINT_NODE_BASE_RADIUS,
  TopologyNodeShape,
  TopologyShapeGeometry,
  cylinderCapHalfHeight,
  geometryForShape,
  iconForNode,
  shapeGeometryForNode,
} from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/TopologyNodeShape";
import { TopologyPoint } from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/TopologyGraphUtil";

/*
 * The device role icons as the map draws them (#12555): line drawings on a
 * 24-unit grid, written by hand as SVG path data and turned once into move,
 * line, cubic and close commands that the SVG map and the PDF export both
 * draw. An arc is the one thing a PDF path cannot draw, which is why arcs
 * become cubics here rather than in each renderer.
 *
 * And the room each silhouette gives an icon: every drawing has to sit
 * inside every shape, with its own line width and the shape's outline
 * clear, at the size a device is drawn and at the smaller size an endpoint
 * is - an icon that runs over the outline reads as a smudge.
 */

const ALL_SHAPES: ReadonlyArray<TopologyNodeShape> = [
  "circle",
  "rounded-square",
  "diamond",
  "triangle",
  "hexagon",
  "tower",
  "cylinder",
  "rect",
];

interface InkPoint {
  x: number;
  y: number;
  // How far the ink reaches from the point: half a line, or a dot's radius.
  reach: number;
}

function lerp(from: number, to: number, t: number): number {
  return from + (to - from) * t;
}

function cubic(
  p0: number,
  p1: number,
  p2: number,
  p3: number,
  t: number,
): number {
  const u: number = 1 - t;
  return (
    u * u * u * p0 + 3 * u * u * t * p1 + 3 * u * t * t * p2 + t * t * t * p3
  );
}

// Points along every line and curve of a drawing, and its dots, on its grid.
function inkOf(drawing: RoleIconDrawing): Array<InkPoint> {
  const half: number = ROLE_ICON_STROKE_WIDTH / 2;
  const points: Array<InkPoint> = [];
  let current: { x: number; y: number } = { x: 0, y: 0 };
  let start: { x: number; y: number } = { x: 0, y: 0 };

  const lineTo: (x: number, y: number) => void = (
    x: number,
    y: number,
  ): void => {
    for (let step: number = 1; step <= 16; step++) {
      const t: number = step / 16;
      points.push({
        x: lerp(current.x, x, t),
        y: lerp(current.y, y, t),
        reach: half,
      });
    }
    current = { x: x, y: y };
  };

  for (const command of drawing.commands) {
    if (command.op === "M") {
      current = { x: command.x, y: command.y };
      start = current;
      points.push({ x: command.x, y: command.y, reach: half });
    } else if (command.op === "L") {
      lineTo(command.x, command.y);
    } else if (command.op === "C") {
      for (let step: number = 1; step <= 32; step++) {
        const t: number = step / 32;
        points.push({
          x: cubic(current.x, command.x1, command.x2, command.x, t),
          y: cubic(current.y, command.y1, command.y2, command.y, t),
          reach: half,
        });
      }
      current = { x: command.x, y: command.y };
    } else {
      lineTo(start.x, start.y);
    }
  }

  for (const dot of drawing.dots) {
    points.push({ x: dot.cx, y: dot.cy, reach: dot.r });
  }

  return points;
}

// Signed distance from a point to a rounded rectangle centred on the origin.
function roundedRectDistance(
  x: number,
  y: number,
  halfWidth: number,
  halfHeight: number,
  radius: number,
): number {
  const qx: number = Math.abs(x) - (halfWidth - radius);
  const qy: number = Math.abs(y) - (halfHeight - radius);
  const outside: number = Math.hypot(Math.max(qx, 0), Math.max(qy, 0));
  const inside: number = Math.min(Math.max(qx, qy), 0);
  return outside + inside - radius;
}

// How far inside a convex polygon a point is: its distance to the nearest edge.
function polygonClearance(
  points: ReadonlyArray<TopologyPoint>,
  x: number,
  y: number,
): number {
  let area: number = 0;
  for (let index: number = 0; index < points.length; index++) {
    const a: TopologyPoint = points[index]!;
    const b: TopologyPoint = points[(index + 1) % points.length]!;
    area += a.x * b.y - b.x * a.y;
  }
  const orientation: number = area > 0 ? 1 : -1;

  let clearance: number = Infinity;
  for (let index: number = 0; index < points.length; index++) {
    const a: TopologyPoint = points[index]!;
    const b: TopologyPoint = points[(index + 1) % points.length]!;
    const length: number = Math.hypot(b.x - a.x, b.y - a.y);
    const cross: number = (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
    clearance = Math.min(clearance, (orientation * cross) / length);
  }
  return clearance;
}

/*
 * How far inside the silhouette a point is, in pixels; negative outside. A
 * drum's room is under the front rim of its top cap, not on it.
 */
function clearanceInside(
  geometry: TopologyShapeGeometry,
  x: number,
  y: number,
): number {
  if (geometry.points.length > 0) {
    return polygonClearance(geometry.points, x, y);
  }
  if (geometry.shape === "circle") {
    return geometry.halfWidth - Math.hypot(x, y);
  }
  if (geometry.shape === "cylinder") {
    const ry: number = cylinderCapHalfHeight(geometry.halfHeight);
    const top: number = -geometry.halfHeight + ry;
    const bottom: number = geometry.halfHeight - ry;
    const across: number = Math.min(1, Math.abs(x) / geometry.halfWidth);
    const curve: number = ry * Math.sqrt(1 - across * across);
    return Math.min(
      geometry.halfWidth - Math.abs(x),
      y - (top + curve),
      bottom + curve - y,
    );
  }
  return -roundedRectDistance(
    x,
    y,
    geometry.halfWidth,
    geometry.halfHeight,
    geometry.cornerRadius,
  );
}

interface Fit {
  // The least room left between the icon's ink and the outline's inner edge.
  leastClearance: number;
  icon: NetworkDeviceRoleIcon;
}

function tightestFit(
  geometry: TopologyShapeGeometry,
  outlineWidth: number,
): Fit {
  const unit: number = geometry.iconSize / ROLE_ICON_GRID;
  let tightest: Fit = { leastClearance: Infinity, icon: "router" };

  for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
    for (const point of inkOf(ROLE_ICON_DRAWINGS[icon])) {
      const x: number = (point.x - ROLE_ICON_GRID / 2) * unit;
      const y: number =
        geometry.iconOffsetY + (point.y - ROLE_ICON_GRID / 2) * unit;
      const clearance: number =
        clearanceInside(geometry, x, y) - point.reach * unit - outlineWidth / 2;
      if (clearance < tightest.leastClearance) {
        tightest = { leastClearance: clearance, icon: icon };
      }
    }
  }

  return tightest;
}

describe("ROLE_ICON_DRAWINGS", () => {
  test("holds a drawing for every icon key, and for nothing else", () => {
    expect(Object.keys(ROLE_ICON_DRAWINGS).sort()).toEqual(
      Array.from(NETWORK_DEVICE_ROLE_ICONS).sort(),
    );
  });

  test("every drawing draws something, starting with a move", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      const drawing: RoleIconDrawing = ROLE_ICON_DRAWINGS[icon];
      expect({ icon: icon, first: drawing.commands[0]?.op }).toEqual({
        icon: icon,
        first: "M",
      });
      const drawsALine: boolean = drawing.commands.some(
        (command: RoleIconCommand): boolean => {
          return command.op === "L" || command.op === "C";
        },
      );
      expect(drawsALine || drawing.dots.length > 0).toBe(true);
    }
  });

  // What the PDF painter can draw: no arcs, no relative moves, no quadratics.
  test("every drawing is moves, lines, cubics and closes only", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      for (const command of ROLE_ICON_DRAWINGS[icon].commands) {
        expect(["M", "L", "C", "Z"]).toContain(command.op);
      }
      expect(ROLE_ICON_DRAWINGS[icon].pathData).toMatch(/^[MLCZ0-9 .-]+$/);
    }
  });

  test("every coordinate is a finite number", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      for (const command of ROLE_ICON_DRAWINGS[icon].commands) {
        for (const value of Object.values(command)) {
          if (typeof value === "number") {
            expect(Number.isFinite(value)).toBe(true);
          }
        }
      }
    }
  });

  // A round line end on the grid's edge would be cut by the room it is drawn in.
  test("no drawing's ink, line width and dots included, leaves its grid", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      for (const point of inkOf(ROLE_ICON_DRAWINGS[icon])) {
        const inside: boolean =
          point.x - point.reach >= -0.001 &&
          point.y - point.reach >= -0.001 &&
          point.x + point.reach <= ROLE_ICON_GRID + 0.001 &&
          point.y + point.reach <= ROLE_ICON_GRID + 0.001;
        expect({ icon: icon, inside: inside }).toEqual({
          icon: icon,
          inside: true,
        });
      }
    }
  });

  test("the drawings use the middle of the grid, so none looks shrunk beside the others", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      const ink: Array<InkPoint> = inkOf(ROLE_ICON_DRAWINGS[icon]);
      const width: number =
        Math.max(
          ...ink.map((point: InkPoint): number => {
            return point.x + point.reach;
          }),
        ) -
        Math.min(
          ...ink.map((point: InkPoint): number => {
            return point.x - point.reach;
          }),
        );
      const height: number =
        Math.max(
          ...ink.map((point: InkPoint): number => {
            return point.y + point.reach;
          }),
        ) -
        Math.min(
          ...ink.map((point: InkPoint): number => {
            return point.y - point.reach;
          }),
        );
      expect({ icon: icon, big: Math.max(width, height) >= 14 }).toEqual({
        icon: icon,
        big: true,
      });
    }
  });

  test("no two icons are the same drawing", () => {
    const seen: Map<string, string> = new Map<string, string>();
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      const drawing: RoleIconDrawing = ROLE_ICON_DRAWINGS[icon];
      const signature: string = `${drawing.pathData}|${JSON.stringify(drawing.dots)}`;
      expect(seen.get(signature)).toBeUndefined();
      seen.set(signature, icon);
    }
  });

  test("a dot is a dot: a positive radius no wider than three units", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      for (const dot of ROLE_ICON_DRAWINGS[icon]
        .dots as ReadonlyArray<RoleIconDot>) {
        expect(dot.r).toBeGreaterThan(0);
        expect(dot.r).toBeLessThanOrEqual(3);
      }
    }
  });

  test("the path data is the commands, and reads back as them", () => {
    for (const icon of NETWORK_DEVICE_ROLE_ICONS) {
      const drawing: RoleIconDrawing = ROLE_ICON_DRAWINGS[icon];
      expect(roleIconPathDataFor(drawing.commands)).toBe(drawing.pathData);
      expect(normalizeRoleIconPath(drawing.pathData)).toEqual(drawing.commands);
    }
  });
});

describe("normalizeRoleIconPath", () => {
  test("keeps moves and lines, and turns H and V into lines", () => {
    expect(normalizeRoleIconPath("M2 3 H10 V8 L4 4 Z")).toEqual([
      { op: "M", x: 2, y: 3 },
      { op: "L", x: 10, y: 3 },
      { op: "L", x: 10, y: 8 },
      { op: "L", x: 4, y: 4 },
      { op: "Z" },
    ]);
  });

  test("numbers after a move's first pair are lines, as in SVG", () => {
    expect(normalizeRoleIconPath("M1 1 2 2 3 3")).toEqual([
      { op: "M", x: 1, y: 1 },
      { op: "L", x: 2, y: 2 },
      { op: "L", x: 3, y: 3 },
    ]);
  });

  test("a command's numbers may repeat without its letter", () => {
    expect(normalizeRoleIconPath("M0 0 C1 1 2 2 3 3 4 4 5 5 6 6 H8 9")).toEqual(
      [
        { op: "M", x: 0, y: 0 },
        { op: "C", x1: 1, y1: 1, x2: 2, y2: 2, x: 3, y: 3 },
        { op: "C", x1: 4, y1: 4, x2: 5, y2: 5, x: 6, y: 6 },
        { op: "L", x: 8, y: 6 },
        { op: "L", x: 9, y: 6 },
      ],
    );
  });

  test("reads commas, signs and numbers run together, as path data allows", () => {
    expect(normalizeRoleIconPath("M1,2L-3.5-4.25L.5.75")).toEqual([
      { op: "M", x: 1, y: 2 },
      { op: "L", x: -3.5, y: -4.25 },
      { op: "L", x: 0.5, y: 0.75 },
    ]);
  });

  test("a close returns the pen to where its line began", () => {
    expect(normalizeRoleIconPath("M2 2 L6 2 Z M10 10 L12 10 Z")).toEqual([
      { op: "M", x: 2, y: 2 },
      { op: "L", x: 6, y: 2 },
      { op: "Z" },
      { op: "M", x: 10, y: 10 },
      { op: "L", x: 12, y: 10 },
      { op: "Z" },
    ]);
  });

  test("rounds every number to a thousandth of a unit", () => {
    expect(normalizeRoleIconPath("M1.23456 2.98765 L3.00049 4.0006")).toEqual([
      { op: "M", x: 1.235, y: 2.988 },
      { op: "L", x: 3, y: 4.001 },
    ]);
  });

  describe("an arc becomes cubic curves", () => {
    // How far a converted arc strays from its circle, at its worst.
    function worstStray(
      commands: Array<RoleIconCommand>,
      cx: number,
      cy: number,
      radius: number,
    ): number {
      let worst: number = 0;
      let current: { x: number; y: number } = { x: 0, y: 0 };
      for (const command of commands) {
        if (command.op === "M") {
          current = { x: command.x, y: command.y };
        } else if (command.op === "C") {
          for (let step: number = 0; step <= 64; step++) {
            const t: number = step / 64;
            const x: number = cubic(
              current.x,
              command.x1,
              command.x2,
              command.x,
              t,
            );
            const y: number = cubic(
              current.y,
              command.y1,
              command.y2,
              command.y,
              t,
            );
            worst = Math.max(
              worst,
              Math.abs(Math.hypot(x - cx, y - cy) - radius),
            );
          }
          current = { x: command.x, y: command.y };
        }
      }
      return worst;
    }

    test("a quarter circle is one curve, ending where the arc ends", () => {
      const commands: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M12 2 A10 10 0 0 1 22 12",
      );

      expect(commands).toHaveLength(2);
      expect(commands[1]).toMatchObject({ op: "C", x: 22, y: 12 });
      expect(worstStray(commands, 12, 12, 10)).toBeLessThan(0.01);
    });

    test("a half circle is two curves, a three-quarter circle three", () => {
      const half: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M2 12 A10 10 0 0 1 22 12",
      );
      expect(half).toHaveLength(3);
      expect(worstStray(half, 12, 12, 10)).toBeLessThan(0.01);

      const threeQuarters: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M12 2 A10 10 0 1 1 2 12",
      );
      expect(threeQuarters).toHaveLength(4);
      expect(worstStray(threeQuarters, 12, 12, 10)).toBeLessThan(0.01);
      expect(threeQuarters[3]).toMatchObject({ op: "C", x: 2, y: 12 });
    });

    test("the sweep flag picks the side the arc bulges to", () => {
      const clockwise: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M2 12 A10 10 0 0 1 22 12",
      );
      const counter: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M2 12 A10 10 0 0 0 22 12",
      );
      // In SVG's y-down space, sweep 1 from left to right passes over the top.
      expect((clockwise[1] as { y: number }).y).toBeCloseTo(2, 3);
      expect((counter[1] as { y: number }).y).toBeCloseTo(22, 3);
    });

    test("radii too small to reach the end are scaled up until they do", () => {
      const commands: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M0 0 A1 1 0 0 1 10 0",
      );
      expect(worstStray(commands, 5, 0, 5)).toBeLessThan(0.01);
      expect(commands[commands.length - 1]).toMatchObject({ x: 10, y: 0 });
    });

    test("an arc with no radius is a line, and one to where it starts is nothing", () => {
      expect(normalizeRoleIconPath("M1 1 A0 4 0 0 1 5 5")).toEqual([
        { op: "M", x: 1, y: 1 },
        { op: "L", x: 5, y: 5 },
      ]);
      expect(normalizeRoleIconPath("M1 1 A3 3 0 0 1 1 1")).toEqual([
        { op: "M", x: 1, y: 1 },
      ]);
    });

    test("an ellipse is followed as closely as a circle", () => {
      const commands: Array<RoleIconCommand> = normalizeRoleIconPath(
        "M2 12 A10 5 0 0 1 22 12",
      );
      let current: { x: number; y: number } = { x: 2, y: 12 };
      for (const command of commands) {
        if (command.op !== "C") {
          continue;
        }
        for (let step: number = 0; step <= 32; step++) {
          const t: number = step / 32;
          const x: number = cubic(
            current.x,
            command.x1,
            command.x2,
            command.x,
            t,
          );
          const y: number = cubic(
            current.y,
            command.y1,
            command.y2,
            command.y,
            t,
          );
          const onEllipse: number =
            ((x - 12) * (x - 12)) / 100 + ((y - 12) * (y - 12)) / 25;
          expect(Math.abs(onEllipse - 1)).toBeLessThan(0.005);
        }
        current = { x: command.x, y: command.y };
      }
    });
  });

  describe("refuses a path it would draw wrong", () => {
    test("a relative command", () => {
      expect(() => {
        return normalizeRoleIconPath("m1 1 l2 2");
      }).toThrow(/absolute/);
    });

    test("a command it does not draw, such as a quadratic", () => {
      expect(() => {
        return normalizeRoleIconPath("M1 1 Q2 2 3 3");
      }).toThrow(/"Q"/);
    });

    test("a command missing its numbers", () => {
      expect(() => {
        return normalizeRoleIconPath("M1");
      }).toThrow();
      expect(() => {
        return normalizeRoleIconPath("M1 1 L");
      }).toThrow(/missing its numbers/);
      expect(() => {
        return normalizeRoleIconPath("M1 1 C1 2 3");
      }).toThrow();
    });

    test("numbers with no command before them, or after a close", () => {
      expect(() => {
        return normalizeRoleIconPath("1 2 3");
      }).toThrow(/no command/);
      expect(() => {
        return normalizeRoleIconPath("M1 1 L2 2 Z 3 3");
      }).toThrow(/no command/);
    });
  });

  test("an empty path is no commands", () => {
    expect(normalizeRoleIconPath("")).toEqual([]);
  });
});

describe("roleIconPathDataFor", () => {
  test("writes each command with its letter, as SVG reads it", () => {
    expect(
      roleIconPathDataFor([
        { op: "M", x: 1, y: 2 },
        { op: "L", x: 3, y: 4 },
        { op: "C", x1: 5, y1: 6, x2: 7, y2: 8, x: 9, y: 10 },
        { op: "Z" },
      ]),
    ).toBe("M1 2L3 4C5 6 7 8 9 10Z");
  });

  test("writes nothing for no commands", () => {
    expect(roleIconPathDataFor([])).toBe("");
  });
});

describe("the room each silhouette gives an icon", () => {
  test("every shape has a square for its icon, growing with the shape", () => {
    for (const shape of ALL_SHAPES) {
      const small: TopologyShapeGeometry = geometryForShape(shape, 9);
      const large: TopologyShapeGeometry = geometryForShape(shape, 18);
      expect(small.iconSize).toBeGreaterThan(0);
      expect(large.iconSize).toBeCloseTo(small.iconSize * 2, 1);
      expect(large.iconOffsetY).toBeCloseTo(small.iconOffsetY * 2, 1);
    }
  });

  test("the icon sits on the centre, low in a triangle and under a drum's rim", () => {
    for (const shape of ALL_SHAPES) {
      const geometry: TopologyShapeGeometry = geometryForShape(
        shape,
        DEVICE_NODE_BASE_RADIUS,
      );
      if (shape === "triangle" || shape === "cylinder") {
        expect(geometry.iconOffsetY).toBeGreaterThan(0);
      } else {
        expect(geometry.iconOffsetY).toBe(0);
      }
    }
  });

  /*
   * Big enough to read: an icon is a third of a 48px node at the least, and
   * no square is wider than its shape.
   */
  test("the square is most of the shape, and never wider than it", () => {
    for (const shape of ALL_SHAPES) {
      const geometry: TopologyShapeGeometry = geometryForShape(
        shape,
        DEVICE_NODE_BASE_RADIUS,
      );
      expect(geometry.iconSize).toBeGreaterThanOrEqual(
        DEVICE_NODE_BASE_RADIUS * 0.9,
      );
      expect(geometry.iconSize).toBeLessThanOrEqual(geometry.halfWidth * 2);
    }
  });

  test.each(
    ALL_SHAPES.map((shape: TopologyNodeShape) => {
      return [shape];
    }),
  )(
    "every icon fits inside a device's %s, with its outline clear",
    (shape: TopologyNodeShape) => {
      const fit: Fit = tightestFit(
        geometryForShape(shape, DEVICE_NODE_BASE_RADIUS),
        2,
      );
      expect({
        shape: shape,
        icon: fit.icon,
        fits: fit.leastClearance >= 0,
      }).toEqual({
        shape: shape,
        icon: fit.icon,
        fits: true,
      });
    },
  );

  test.each(
    ALL_SHAPES.map((shape: TopologyNodeShape) => {
      return [shape];
    }),
  )(
    "every icon fits inside an endpoint's smaller %s too",
    (shape: TopologyNodeShape) => {
      const fit: Fit = tightestFit(
        geometryForShape(shape, ENDPOINT_NODE_BASE_RADIUS),
        1.5,
      );
      expect({
        shape: shape,
        icon: fit.icon,
        fits: fit.leastClearance >= 0,
      }).toEqual({
        shape: shape,
        icon: fit.icon,
        fits: true,
      });
    },
  );
});

describe("iconForNode", () => {
  const node: (
    overrides: Partial<NetworkTopologyNode>,
  ) => NetworkTopologyNode = (
    overrides: Partial<NetworkTopologyNode>,
  ): NetworkTopologyNode => {
    return {
      id: "device-1",
      name: "kiosk-1",
      isManaged: true,
      status: "up",
      kind: "device",
      ...overrides,
    };
  };

  test("is the icon the node's role was stamped with", () => {
    expect(iconForNode(node({ roleIcon: "kiosk" }))).toBe("kiosk");
  });

  // No built-in icon stands in: the map draws the shape alone, as it always has.
  test("a node with no icon - an old payload, or a role without one - has none", () => {
    expect(iconForNode(node({}))).toBeUndefined();
    expect(iconForNode(node({ role: "router" }))).toBeUndefined();
    expect(
      iconForNode(node({ role: "printer", roleShape: "rect" })),
    ).toBeUndefined();
  });

  test("an icon the map has no drawing for is none, never a guess", () => {
    expect(
      iconForNode(node({ roleIcon: "toaster" as NetworkDeviceRoleIcon })),
    ).toBeUndefined();
  });

  test("the node's geometry has the room the icon is drawn in", () => {
    const geometry: TopologyShapeGeometry = shapeGeometryForNode(
      node({ roleShape: "rect", roleIcon: "kiosk" }),
    );
    expect(geometry.shape).toBe("rect");
    expect(geometry.iconSize).toBeGreaterThan(0);
  });
});
