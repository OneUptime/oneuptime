import {
  NETWORK_DEVICE_ROLE_ICONS,
  NetworkDeviceRoleIcon,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";

/*
 * What each device role icon looks like (#12555).
 *
 * Every icon is a line drawing on a 24 × 24 grid, stroked 2 units wide with
 * round ends and corners, plus a few filled dots: the same build as the
 * outline icons everywhere else in the dashboard, so the set reads as one
 * family. One colour, no fill: the map draws an icon in white on a node's
 * status colour, or in the outline's colour on a hollow node, and an icon
 * that brought colours of its own would fight the status it sits on.
 *
 * Written as SVG path data, which is easy to read and to review, then
 * normalised once, when this module loads, into the four commands both
 * media can draw: move, line, cubic curve and close. The live map draws the
 * result as SVG; the PDF export has no arcs, so it needs the curves - and
 * drawing both from the same commands means the map and the page can never
 * show two different icons.
 *
 * Pure and react-free so App/Tests can check every drawing without a DOM.
 */

/** The grid every icon is drawn on, in its own units. */
export const ROLE_ICON_GRID: number = 24;

/** How wide an icon's lines are, in grid units. */
export const ROLE_ICON_STROKE_WIDTH: number = 2;

export type RoleIconCommand =
  | { op: "M"; x: number; y: number }
  | { op: "L"; x: number; y: number }
  | {
      op: "C";
      x1: number;
      y1: number;
      x2: number;
      y2: number;
      x: number;
      y: number;
    }
  | { op: "Z" };

export interface RoleIconDot {
  cx: number;
  cy: number;
  r: number;
}

export interface RoleIconDrawing {
  // The stroked lines, as move, line, cubic and close commands.
  commands: ReadonlyArray<RoleIconCommand>;
  // The same lines as an SVG path's `d`.
  pathData: string;
  // Filled dots: a status light, a key, the dot under the wifi arcs.
  dots: ReadonlyArray<RoleIconDot>;
}

// Three decimals is a thousandth of a grid unit: far under a printed dot.
function round(value: number): number {
  return Math.round(value * 1000) / 1000;
}

type Point = { x: number; y: number };

/*
 * One elliptical arc as cubic curves, at most a quarter turn each - the
 * conversion in the SVG specification's implementation notes (B.2.4), which
 * is what a browser does itself. A quarter turn per curve keeps the error far
 * under a thousandth of the radius.
 */
function arcToCurves(
  from: Point,
  rxIn: number,
  ryIn: number,
  rotationDegrees: number,
  largeArc: boolean,
  sweep: boolean,
  to: Point,
): Array<RoleIconCommand> {
  if (from.x === to.x && from.y === to.y) {
    return [];
  }
  let rx: number = Math.abs(rxIn);
  let ry: number = Math.abs(ryIn);
  if (rx === 0 || ry === 0) {
    return [{ op: "L", x: to.x, y: to.y }];
  }

  const phi: number = (rotationDegrees * Math.PI) / 180;
  const cosPhi: number = Math.cos(phi);
  const sinPhi: number = Math.sin(phi);
  const halfDx: number = (from.x - to.x) / 2;
  const halfDy: number = (from.y - to.y) / 2;
  const x1p: number = cosPhi * halfDx + sinPhi * halfDy;
  const y1p: number = -sinPhi * halfDx + cosPhi * halfDy;

  // Radii too small to reach the end point are scaled up until they just do.
  const lambda: number = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
  if (lambda > 1) {
    rx *= Math.sqrt(lambda);
    ry *= Math.sqrt(lambda);
  }

  const rx2: number = rx * rx;
  const ry2: number = ry * ry;
  const numerator: number = Math.max(
    0,
    rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p,
  );
  const denominator: number = rx2 * y1p * y1p + ry2 * x1p * x1p;
  let coefficient: number = Math.sqrt(numerator / denominator);
  if (largeArc === sweep) {
    coefficient = -coefficient;
  }
  const cxp: number = (coefficient * rx * y1p) / ry;
  const cyp: number = (-coefficient * ry * x1p) / rx;
  const cx: number = cosPhi * cxp - sinPhi * cyp + (from.x + to.x) / 2;
  const cy: number = sinPhi * cxp + cosPhi * cyp + (from.y + to.y) / 2;

  const angleBetween: (
    ux: number,
    uy: number,
    vx: number,
    vy: number,
  ) => number = (ux: number, uy: number, vx: number, vy: number): number => {
    const cosine: number =
      (ux * vx + uy * vy) / (Math.hypot(ux, uy) * Math.hypot(vx, vy));
    const angle: number = Math.acos(Math.max(-1, Math.min(1, cosine)));
    return ux * vy - uy * vx < 0 ? -angle : angle;
  };

  const startX: number = (x1p - cxp) / rx;
  const startY: number = (y1p - cyp) / ry;
  const endX: number = (-x1p - cxp) / rx;
  const endY: number = (-y1p - cyp) / ry;
  const startAngle: number = angleBetween(1, 0, startX, startY);
  let sweepAngle: number = angleBetween(startX, startY, endX, endY);
  if (!sweep && sweepAngle > 0) {
    sweepAngle -= 2 * Math.PI;
  } else if (sweep && sweepAngle < 0) {
    sweepAngle += 2 * Math.PI;
  }

  const segments: number = Math.max(
    1,
    Math.ceil(Math.abs(sweepAngle) / (Math.PI / 2) - 1e-9),
  );
  const step: number = sweepAngle / segments;
  const handle: number = (4 / 3) * Math.tan(step / 4);

  const onEllipse: (ux: number, uy: number) => Point = (
    ux: number,
    uy: number,
  ): Point => {
    return {
      x: cx + rx * ux * cosPhi - ry * uy * sinPhi,
      y: cy + rx * ux * sinPhi + ry * uy * cosPhi,
    };
  };

  const curves: Array<RoleIconCommand> = [];
  let angle: number = startAngle;
  for (let index: number = 0; index < segments; index++) {
    const next: number = angle + step;
    const control1: Point = onEllipse(
      Math.cos(angle) - handle * Math.sin(angle),
      Math.sin(angle) + handle * Math.cos(angle),
    );
    const control2: Point = onEllipse(
      Math.cos(next) + handle * Math.sin(next),
      Math.sin(next) - handle * Math.cos(next),
    );
    // The last curve ends exactly where the arc was asked to end.
    const end: Point =
      index === segments - 1 ? to : onEllipse(Math.cos(next), Math.sin(next));
    curves.push({
      op: "C",
      x1: control1.x,
      y1: control1.y,
      x2: control2.x,
      y2: control2.y,
      x: end.x,
      y: end.y,
    });
    angle = next;
  }
  return curves;
}

// A command is one letter; a number such as 1e-5 holds a letter too.
const COMMAND_LETTER: RegExp = /^[A-Za-z]$/;

// How many numbers each command takes.
const ARGUMENT_COUNT: Record<string, number> = {
  M: 2,
  L: 2,
  H: 1,
  V: 1,
  C: 6,
  A: 7,
  Z: 0,
};

/**
 * SVG path data, absolute commands only (M L H V C A Z), as move, line, cubic
 * and close commands. Throws on anything else: the drawings below are
 * written by hand, and a typo must fail a test rather than draw half an icon.
 */
export function normalizeRoleIconPath(
  pathData: string,
): Array<RoleIconCommand> {
  const tokens: Array<string> =
    pathData.match(/[A-Za-z]|-?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/g) || [];
  const commands: Array<RoleIconCommand> = [];
  let current: Point = { x: 0, y: 0 };
  let subpathStart: Point = { x: 0, y: 0 };
  let index: number = 0;
  let letter: string = "";

  const number: () => number = (): number => {
    const token: string | undefined = tokens[index++];
    const value: number = Number(token);
    if (token === undefined || !Number.isFinite(value)) {
      throw new Error(`Bad number "${token}" in icon path "${pathData}".`);
    }
    return value;
  };

  while (index < tokens.length) {
    const token: string = tokens[index]!;
    if (COMMAND_LETTER.test(token)) {
      letter = token;
      index++;
      if (!(letter in ARGUMENT_COUNT)) {
        throw new Error(
          `Icon paths take absolute M, L, H, V, C, A and Z only, not "${letter}": "${pathData}".`,
        );
      }
    } else if (!letter || letter === "Z") {
      throw new Error(`A number with no command in icon path "${pathData}".`);
    }

    if (letter === "Z") {
      commands.push({ op: "Z" });
      current = subpathStart;
      continue;
    }

    if (index >= tokens.length && ARGUMENT_COUNT[letter]! > 0) {
      throw new Error(`"${letter}" is missing its numbers in "${pathData}".`);
    }

    if (letter === "M") {
      current = { x: number(), y: number() };
      subpathStart = current;
      commands.push({ op: "M", x: current.x, y: current.y });
      // Numbers after a move's first pair are lines, as in SVG.
      letter = "L";
    } else if (letter === "L") {
      current = { x: number(), y: number() };
      commands.push({ op: "L", x: current.x, y: current.y });
    } else if (letter === "H") {
      current = { x: number(), y: current.y };
      commands.push({ op: "L", x: current.x, y: current.y });
    } else if (letter === "V") {
      current = { x: current.x, y: number() };
      commands.push({ op: "L", x: current.x, y: current.y });
    } else if (letter === "C") {
      const x1: number = number();
      const y1: number = number();
      const x2: number = number();
      const y2: number = number();
      current = { x: number(), y: number() };
      commands.push({
        op: "C",
        x1: x1,
        y1: y1,
        x2: x2,
        y2: y2,
        x: current.x,
        y: current.y,
      });
    } else if (letter === "A") {
      const rx: number = number();
      const ry: number = number();
      const rotation: number = number();
      const largeArc: boolean = number() !== 0;
      const sweep: boolean = number() !== 0;
      const to: Point = { x: number(), y: number() };
      commands.push(
        ...arcToCurves(current, rx, ry, rotation, largeArc, sweep, to),
      );
      current = to;
    }
  }

  return commands.map((command: RoleIconCommand): RoleIconCommand => {
    if (command.op === "Z") {
      return command;
    }
    if (command.op === "C") {
      return {
        op: "C",
        x1: round(command.x1),
        y1: round(command.y1),
        x2: round(command.x2),
        y2: round(command.y2),
        x: round(command.x),
        y: round(command.y),
      };
    }
    return { op: command.op, x: round(command.x), y: round(command.y) };
  });
}

/** Commands back as an SVG path's `d`. */
export function roleIconPathDataFor(
  commands: ReadonlyArray<RoleIconCommand>,
): string {
  return commands
    .map((command: RoleIconCommand): string => {
      if (command.op === "Z") {
        return "Z";
      }
      if (command.op === "C") {
        return `C${command.x1} ${command.y1} ${command.x2} ${command.y2} ${command.x} ${command.y}`;
      }
      return `${command.op}${command.x} ${command.y}`;
    })
    .join("");
}

// A rounded rectangle, clockwise from the top left corner's end.
function box(
  x: number,
  y: number,
  width: number,
  height: number,
  radius: number,
): string {
  const right: number = x + width;
  const bottom: number = y + height;
  return [
    `M${x + radius} ${y}`,
    `H${right - radius}`,
    `A${radius} ${radius} 0 0 1 ${right} ${y + radius}`,
    `V${bottom - radius}`,
    `A${radius} ${radius} 0 0 1 ${right - radius} ${bottom}`,
    `H${x + radius}`,
    `A${radius} ${radius} 0 0 1 ${x} ${bottom - radius}`,
    `V${y + radius}`,
    `A${radius} ${radius} 0 0 1 ${x + radius} ${y}`,
    "Z",
  ].join(" ");
}

function dot(cx: number, cy: number, r: number): RoleIconDot {
  return { cx: cx, cy: cy, r: r };
}

interface RoleIconSource {
  path: string;
  dots?: Array<RoleIconDot>;
}

/*
 * The drawings, on the 24-unit grid. Each keeps two units clear of the
 * grid's edge where it can, so a round line end never touches the edge of
 * the room the map gives it.
 */
const ROLE_ICON_SOURCES: Record<NetworkDeviceRoleIcon, RoleIconSource> = {
  // The router symbol network diagrams draw: two arrows in, two arrows out.
  router: {
    path: [
      "M14 10 L18.5 5.5 M15 5.5 H18.5 V9",
      "M10 14 L5.5 18.5 M9 18.5 H5.5 V15",
      "M5.5 5.5 L10 10 M6.5 10 H10 V6.5",
      "M18.5 18.5 L14 14 M17.5 14 H14 V17.5",
    ].join(" "),
  },
  // Traffic both ways, the switch symbol.
  switch: {
    path: "M4.5 8.5 H19.5 M16 5 L19.5 8.5 L16 12 M19.5 15.5 H4.5 M8 12 L4.5 15.5 L8 19",
  },
  // A brick wall.
  firewall: {
    path: [
      box(3.5, 5.5, 17, 13, 1.5),
      "M3.5 10 H20.5 M3.5 14 H20.5",
      "M12 5.5 V10 M7.75 10 V14 M16.25 10 V14 M12 14 V18.5",
    ].join(" "),
  },
  "wireless-access-point": {
    path: [
      "M8.82 14.32 A4.5 4.5 0 0 1 15.18 14.32",
      "M5.99 11.49 A8.5 8.5 0 0 1 18.01 11.49",
      "M3.16 8.66 A12.5 12.5 0 0 1 20.84 8.66",
    ].join(" "),
    dots: [dot(12, 17.5, 1.6)],
  },
  // One in, spread across three.
  "load-balancer": {
    path: "M7 12 L17 5.6 M7 12 H17 M7 12 L17 18.4",
    dots: [
      dot(5, 12, 2.2),
      dot(19, 5, 2.2),
      dot(19, 12, 2.2),
      dot(19, 19, 2.2),
    ],
  },
  modem: {
    path: [box(3, 10, 18, 9, 2), "M7 10 L5.5 4.5 M17 10 L18.5 4.5"].join(" "),
    dots: [dot(7.5, 14.5, 1.15), dot(10.75, 14.5, 1.15), dot(14, 14.5, 1.15)],
  },
  // A mast sending in both directions.
  cellular: {
    path: [
      "M12 9 L8.5 21 M12 9 L15.5 21 M9.6 17 H14.4",
      "M9.53 4.53 A3.5 3.5 0 0 0 9.53 9.47",
      "M14.47 4.53 A3.5 3.5 0 0 1 14.47 9.47",
      "M7.4 2.4 A6.5 6.5 0 0 0 7.4 11.6",
      "M16.6 2.4 A6.5 6.5 0 0 1 16.6 11.6",
    ].join(" "),
    dots: [dot(12, 7, 1.6)],
  },
  // A globe.
  internet: {
    path: [
      "M3 12 A9 9 0 1 0 21 12 A9 9 0 1 0 3 12 Z",
      "M3 12 H21",
      "M12 3 A4 9 0 0 1 12 21 A4 9 0 0 1 12 3 Z",
    ].join(" "),
  },
  cloud: {
    path: "M7 18.5 H17 A4.5 4.5 0 0 0 17.9 9.6 A6 6 0 0 0 6.6 9.2 A4.7 4.7 0 0 0 7 18.5 Z",
  },
  // Two rack units, each with its status light.
  server: {
    path: [
      box(4, 4, 16, 6.5, 1.5),
      box(4, 13.5, 16, 6.5, 1.5),
      "M11 7.25 H16.5 M11 16.75 H16.5",
    ].join(" "),
    dots: [dot(7.5, 7.25, 1.25), dot(7.5, 16.75, 1.25)],
  },
  // A cube, the usual mark for a virtual machine or a container.
  "virtual-machine": {
    path: "M12 2.5 L20.5 7 V17 L12 21.5 L3.5 17 V7 Z M3.5 7 L12 11.5 L20.5 7 M12 11.5 V21.5",
  },
  // A stack of disks.
  storage: {
    path: [
      "M4.5 6 A7.5 2.75 0 1 0 19.5 6 A7.5 2.75 0 1 0 4.5 6 Z",
      "M4.5 6 V18 A7.5 2.75 0 0 0 19.5 18 V6",
      "M4.5 12 A7.5 2.75 0 0 0 19.5 12",
    ].join(" "),
  },
  desktop: {
    path: [box(3, 4, 18, 11, 2), "M12 15 V19.5 M8 19.5 H16"].join(" "),
  },
  laptop: {
    path: [
      "M6 5 H18 A1.5 1.5 0 0 1 19.5 6.5 V15.5 H4.5 V6.5 A1.5 1.5 0 0 1 6 5 Z",
      "M2.5 19 H21.5 M4.5 15.5 L2.5 19 M19.5 15.5 L21.5 19",
    ].join(" "),
  },
  "mobile-phone": {
    path: [box(7, 2.5, 10, 19, 2.5), "M11 18.5 H13"].join(" "),
  },
  tablet: {
    path: [box(4.5, 3, 15, 18, 2.5), "M11 18 H13"].join(" "),
  },
  // A handset.
  "ip-phone": {
    path: [
      "M8.5 3.5 L10 7.5 L8 9.5 C9 12 12 15 14.5 16 L16.5 14 L20.5 15.5 V18.5",
      "C20.5 19.6 19.6 20.5 18.5 20.5 C10.5 20.5 3.5 13.5 3.5 5.5",
      "C3.5 4.4 4.4 3.5 5.5 3.5 Z",
    ].join(" "),
  },
  printer: {
    path: [
      "M7 8 V4.5 A1 1 0 0 1 8 3.5 H16 A1 1 0 0 1 17 4.5 V8",
      "M7 16.5 H5.5 A2 2 0 0 1 3.5 14.5 V10 A2 2 0 0 1 5.5 8 H18.5",
      "A2 2 0 0 1 20.5 10 V14.5 A2 2 0 0 1 18.5 16.5 H17",
      box(7, 13.5, 10, 7, 0.5),
    ].join(" "),
    dots: [dot(17, 11, 1.1)],
  },
  // A video camera.
  camera: {
    path: [box(3, 7, 12, 10, 2), "M15 10.5 L21 7.5 V16.5 L15 13.5"].join(" "),
  },
  // A screen on two feet: a TV, a sign, a wall display.
  display: {
    path: [box(2.5, 4, 19, 13, 2), "M7.5 17 L6 20.5 M16.5 17 L18 20.5"].join(
      " ",
    ),
  },
  speaker: {
    path: [
      "M4 9.5 H7.5 L12 5.5 V18.5 L7.5 14.5 H4 Z",
      "M15 9 A4.24 4.24 0 0 1 15 15",
      "M17.5 6.5 A7.78 7.78 0 0 1 17.5 17.5",
    ].join(" "),
  },
  // A scanner's window over a barcode.
  "barcode-scanner": {
    path: [
      "M3 7.5 V4 H6.5 M17.5 4 H21 V7.5 M21 16.5 V20 H17.5 M6.5 20 H3 V16.5",
      "M7.5 8 V16 M12 8 V16 M16.5 8 V16",
    ].join(" "),
  },
  // A card terminal: a screen, a keypad and the receipt coming out.
  "pos-terminal": {
    path: [
      box(6, 5, 12, 16.5, 2),
      "M9 5 V2.5 H15 V5",
      box(9, 8, 6, 3.5, 0.5),
    ].join(" "),
    dots: [
      dot(9.25, 15, 0.95),
      dot(12, 15, 0.95),
      dot(14.75, 15, 0.95),
      dot(9.25, 18, 0.95),
      dot(12, 18, 0.95),
      dot(14.75, 18, 0.95),
    ],
  },
  // A free-standing unit with a screen, on its base.
  kiosk: {
    path: [
      "M7 21 V5 A2 2 0 0 1 9 3 H15 A2 2 0 0 1 17 5 V21 M4.5 21 H19.5",
      box(9, 5.5, 6, 6, 0.5),
      "M10 15 H14",
    ].join(" "),
  },
  // A battery with a charge in it.
  ups: {
    path: [
      box(3, 7, 15.5, 10, 2),
      "M21 10.5 V13.5 M12 8.5 L9 12 H12.5 L9.5 15.5",
    ].join(" "),
  },
  // A plug.
  power: {
    path: "M9 2.5 V6.5 M15 2.5 V6.5 M6 6.5 H18 V10 A6 6 0 0 1 6 10 Z M12 16 V21.5",
  },
  // A thermometer.
  sensor: {
    path: "M10 12.8 V4 A2 2 0 0 1 14 4 V12.8 A4.2 4.2 0 1 1 10 12.8 Z M12 8 V15",
    dots: [dot(12, 16.5, 1.6)],
  },
  // A chip.
  "iot-device": {
    path: [
      box(6, 6, 12, 12, 2),
      "M10 10 H14 V14 H10 Z",
      "M9.5 2.5 V6 M14.5 2.5 V6 M9.5 18 V21.5 M14.5 18 V21.5",
      "M2.5 9.5 H6 M2.5 14.5 H6 M18 9.5 H21.5 M18 14.5 H21.5",
    ].join(" "),
  },
  // A door with its handle.
  "door-access": {
    path: "M6 21 V4 A1 1 0 0 1 7 3 H17 A1 1 0 0 1 18 4 V21 M3.5 21 H20.5",
    dots: [dot(15, 12.5, 1.3)],
  },
};

function drawingFor(source: RoleIconSource): RoleIconDrawing {
  const commands: Array<RoleIconCommand> = normalizeRoleIconPath(source.path);
  return {
    commands: commands,
    pathData: roleIconPathDataFor(commands),
    dots: source.dots || [],
  };
}

/** Every icon's drawing, normalised once. */
export const ROLE_ICON_DRAWINGS: Readonly<
  Record<NetworkDeviceRoleIcon, RoleIconDrawing>
> = NETWORK_DEVICE_ROLE_ICONS.reduce(
  (
    drawings: Record<NetworkDeviceRoleIcon, RoleIconDrawing>,
    icon: NetworkDeviceRoleIcon,
  ): Record<NetworkDeviceRoleIcon, RoleIconDrawing> => {
    drawings[icon] = drawingFor(ROLE_ICON_SOURCES[icon]);
    return drawings;
  },
  {} as Record<NetworkDeviceRoleIcon, RoleIconDrawing>,
);
