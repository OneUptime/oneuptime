import { describe, expect, test } from "@jest/globals";
import {
  GAUGE_CARD_CHROME_HEIGHT_IN_PX,
  GAUGE_EDITED_CARD_CHROME_HEIGHT_IN_PX,
  GAUGE_END_ANGLE,
  GAUGE_MIN_SIZE_IN_PX,
  GAUGE_START_ANGLE,
  GAUGE_VIEW_PADDING_HEIGHT_IN_PX,
  GaugeArcGeometry,
  GaugeArcPoint,
  areGaugeBoundsClearOfStatus,
  buildGaugeArcPath,
  computeGaugeArcGeometry,
  computeGaugeContentHeightInPx,
  computeGaugePercentage,
  computeGaugeSize,
  computeGaugeStrokeWidth,
  computeGaugeValueFontPx,
  gaugeAngleForPercentage,
  gaugePointAtAngle,
} from "../../FeatureSet/Dashboard/src/Components/Dashboard/Components/GaugeArcData";

/*
 * The gauge draws a coloured value arc on top of a grey background track.
 * Both must lie on the same circle, at every value — a value arc that asks
 * SVG for a different circle leaves the track, bulges away from it, and
 * rejoins only at the indicator dot. These tests check that geometrically
 * (by deriving the circle each path actually implies) rather than by pinning
 * path strings, so they describe the defect and not the formatting.
 */

// A gauge big enough that mis-centred arcs are unmistakable in the numbers.
const GAUGE_SIZE: number = 200;
const STROKE_WIDTH: number = 12;
const RADIUS: number = (GAUGE_SIZE - STROKE_WIDTH) / 2; // 94
const CENTER: number = GAUGE_SIZE / 2; // 100

interface ParsedArcPath {
  start: GaugeArcPoint;
  end: GaugeArcPoint;
  radius: number;
  largeArcFlag: number;
  sweepFlag: number;
}

const ARC_PATH_PATTERN: RegExp =
  /^M (\S+) (\S+) A (\S+) (\S+) 0 (\d) (\d) (\S+) (\S+)$/;

function parseArcPath(path: string): ParsedArcPath {
  const match: RegExpMatchArray | null = path.match(ARC_PATH_PATTERN);
  if (!match) {
    throw new Error(`Not a single-arc path: ${path}`);
  }
  return {
    start: { x: Number(match[1]), y: Number(match[2]) },
    radius: Number(match[3]),
    largeArcFlag: Number(match[5]),
    sweepFlag: Number(match[6]),
    end: { x: Number(match[7]), y: Number(match[8]) },
  };
}

/*
 * SVG's endpoint-to-centre parameterisation (spec appendix F.6.5), reduced to
 * the circular, unrotated case. This is what a renderer does with the flags,
 * so it is the honest way to ask "which circle did we just draw on?".
 */
function arcCenter(arc: ParsedArcPath): GaugeArcPoint {
  const halfDx: number = (arc.start.x - arc.end.x) / 2;
  const halfDy: number = (arc.start.y - arc.end.y) / 2;
  const chordSquared: number = halfDx * halfDx + halfDy * halfDy;
  const radiusSquared: number = arc.radius * arc.radius;
  // Clamped per the spec; a half-turn makes this exactly zero.
  const scale: number = Math.sqrt(
    Math.max(0, (radiusSquared - chordSquared) / chordSquared),
  );
  const sign: number = arc.largeArcFlag === arc.sweepFlag ? -1 : 1;
  return {
    x: sign * scale * halfDy + (arc.start.x + arc.end.x) / 2,
    y: -sign * scale * halfDx + (arc.start.y + arc.end.y) / 2,
  };
}

function geometryAt(percentage: number): GaugeArcGeometry {
  return computeGaugeArcGeometry({
    gaugeSize: GAUGE_SIZE,
    strokeWidth: STROKE_WIDTH,
    percentage,
  });
}

// Values straddling the midpoint, where the large-arc-flag regression began.
const PERCENTAGES: Array<number> = [
  0.01, 0.25, 0.49, 0.5, 0.500001, 0.51, 0.6667, 0.75, 0.9, 0.99, 1,
];

describe("GaugeArcData.computeGaugePercentage", () => {
  test("maps a value to its position within min..max", () => {
    expect(computeGaugePercentage(50, 0, 100)).toBe(0.5);
    expect(computeGaugePercentage(0, 0, 100)).toBe(0);
    expect(computeGaugePercentage(100, 0, 100)).toBe(1);
  });

  test("handles a range that does not start at zero", () => {
    expect(computeGaugePercentage(75, 50, 100)).toBe(0.5);
  });

  test("clamps values outside the range", () => {
    expect(computeGaugePercentage(-20, 0, 100)).toBe(0);
    expect(computeGaugePercentage(250, 0, 100)).toBe(1);
  });

  test("a non-positive range reads as empty instead of dividing by zero", () => {
    expect(computeGaugePercentage(5, 10, 10)).toBe(0);
    expect(computeGaugePercentage(5, 10, 0)).toBe(0);
  });
});

describe("GaugeArcData.gaugeAngleForPercentage", () => {
  test("sweeps from the left end of the track to the right end", () => {
    expect(gaugeAngleForPercentage(0)).toBe(GAUGE_START_ANGLE);
    expect(gaugeAngleForPercentage(1)).toBe(GAUGE_END_ANGLE);
    expect(gaugeAngleForPercentage(0.5)).toBeCloseTo(Math.PI / 2, 10);
  });

  test("never exceeds a half turn, which is why the arc is never large", () => {
    for (const percentage of PERCENTAGES) {
      const swept: number =
        GAUGE_START_ANGLE - gaugeAngleForPercentage(percentage);
      expect(swept).toBeLessThanOrEqual(Math.PI);
    }
  });
});

describe("GaugeArcData.gaugePointAtAngle", () => {
  test("places the track ends level with the centre, left and right", () => {
    const left: GaugeArcPoint = gaugePointAtAngle(
      CENTER,
      CENTER,
      RADIUS,
      GAUGE_START_ANGLE,
    );
    const right: GaugeArcPoint = gaugePointAtAngle(
      CENTER,
      CENTER,
      RADIUS,
      GAUGE_END_ANGLE,
    );

    expect(left.x).toBeCloseTo(CENTER - RADIUS, 9);
    expect(left.y).toBeCloseTo(CENTER, 9);
    expect(right.x).toBeCloseTo(CENTER + RADIUS, 9);
    expect(right.y).toBeCloseTo(CENTER, 9);
  });

  test("the midpoint sits at the top of the arc (SVG y grows downward)", () => {
    const top: GaugeArcPoint = gaugePointAtAngle(
      CENTER,
      CENTER,
      RADIUS,
      Math.PI / 2,
    );
    expect(top.x).toBeCloseTo(CENTER, 9);
    expect(top.y).toBeCloseTo(CENTER - RADIUS, 9);
  });
});

describe("GaugeArcData.buildGaugeArcPath", () => {
  test("always emits large-arc-flag 0 and sweep-flag 1", () => {
    const path: string = buildGaugeArcPath(
      { x: 6, y: 100 },
      { x: 194, y: 100 },
      94,
    );
    expect(path).toBe("M 6 100 A 94 94 0 0 1 194 100");
  });
});

describe("GaugeArcData.computeGaugeArcGeometry", () => {
  test("derives the radius and centre from the gauge box", () => {
    const arc: GaugeArcGeometry = geometryAt(0.5);
    expect(arc.radius).toBe(RADIUS);
    expect(arc.centerX).toBe(CENTER);
    expect(arc.centerY).toBe(CENTER);
  });

  test("the background track is a single non-large arc", () => {
    const track: ParsedArcPath = parseArcPath(geometryAt(0).backgroundPath);
    expect(track.largeArcFlag).toBe(0);
    expect(track.sweepFlag).toBe(1);
    expect(track.radius).toBe(RADIUS);
  });

  /*
   * The regression: past the midpoint the value arc used large-arc-flag 1,
   * asking for the long way round between the same two endpoints. That is
   * only satisfiable on a different circle, so the arc left the track.
   */
  test("the value arc is never flagged large, at any value", () => {
    for (const percentage of PERCENTAGES) {
      const value: ParsedArcPath = parseArcPath(
        geometryAt(percentage).valuePath,
      );
      expect(value.largeArcFlag).toBe(0);
      expect(value.sweepFlag).toBe(1);
    }
  });

  test("the value arc stays on the track's circle, at any value", () => {
    for (const percentage of PERCENTAGES) {
      const arc: GaugeArcGeometry = geometryAt(percentage);
      const center: GaugeArcPoint = arcCenter(parseArcPath(arc.valuePath));

      expect(center.x).toBeCloseTo(CENTER, 6);
      expect(center.y).toBeCloseTo(CENTER, 6);
    }
  });

  test("value arc and background track agree on their circle", () => {
    const arc: GaugeArcGeometry = geometryAt(0.75);
    const track: ParsedArcPath = parseArcPath(arc.backgroundPath);
    const value: ParsedArcPath = parseArcPath(arc.valuePath);

    expect(value.radius).toBe(track.radius);
    expect(value.start).toEqual(track.start);
    expect(arcCenter(value).x).toBeCloseTo(arcCenter(track).x, 6);
    expect(arcCenter(value).y).toBeCloseTo(arcCenter(track).y, 6);
  });

  test("a full gauge draws exactly the background track", () => {
    const arc: GaugeArcGeometry = geometryAt(1);
    expect(arc.valuePath).toBe(arc.backgroundPath);
  });

  test("the indicator dot sits on the end of the value arc, on the track", () => {
    for (const percentage of PERCENTAGES) {
      const arc: GaugeArcGeometry = geometryAt(percentage);
      const value: ParsedArcPath = parseArcPath(arc.valuePath);

      expect(arc.arcCurrent.x).toBeCloseTo(value.end.x, 9);
      expect(arc.arcCurrent.y).toBeCloseTo(value.end.y, 9);

      const distanceFromCenter: number = Math.hypot(
        arc.arcCurrent.x - CENTER,
        arc.arcCurrent.y - CENTER,
      );
      expect(distanceFromCenter).toBeCloseTo(RADIUS, 9);
    }
  });
});

/*
 * The reported repros, end to end: percentage from the widget's configured
 * range, then the arc that percentage produces.
 */
describe("GaugeArcData dashboard template repros", () => {
  test("Largest Contentful Paint at 4000ms of 0..6000 stays on the track", () => {
    const percentage: number = computeGaugePercentage(4000, 0, 6000);
    expect(percentage).toBeCloseTo(2 / 3, 10);

    const center: GaugeArcPoint = arcCenter(
      parseArcPath(geometryAt(percentage).valuePath),
    );
    expect(center.x).toBeCloseTo(CENTER, 6);
    expect(center.y).toBeCloseTo(CENTER, 6);
  });

  test("CPU Utilization above 50% stays on the track", () => {
    for (const cpuPercent of [51, 62.5, 80, 99.9]) {
      const percentage: number = computeGaugePercentage(cpuPercent, 0, 100);
      const center: GaugeArcPoint = arcCenter(
        parseArcPath(geometryAt(percentage).valuePath),
      );
      expect(center.x).toBeCloseTo(CENTER, 6);
      expect(center.y).toBeCloseTo(CENTER, 6);
    }
  });
});

/*
 * How large the gauge is drawn in its widget's tile. Across it keeps what it
 * always had (the tile less 24px); down it is the largest gauge whose title,
 * arc, value, status and min and max labels fit. The old height rule (1.8px
 * of gauge per px left after 50px) overflowed a wide, short tile - every
 * gauge on a phone, where a dashboard shows its widgets one under another,
 * the board's width wide and 230px tall - and cut its status off.
 */
describe("computeGaugeSize", () => {
  // The old rule, to show what changes and what does not.
  const oldSize: (width: number, height: number) => number = (
    width: number,
    height: number,
  ): number => {
    return Math.max(Math.min(width - 24, (height - 50) * 1.8), 96);
  };

  const room: (height: number) => number = (height: number): number => {
    return (
      height - GAUGE_CARD_CHROME_HEIGHT_IN_PX - GAUGE_VIEW_PADDING_HEIGHT_IN_PX
    );
  };

  // A tile while the board is viewed, which is what all but one test is of.
  const viewedSize: (
    widthInPx: number,
    heightInPx: number,
    hasTitle: boolean,
  ) => number = (
    widthInPx: number,
    heightInPx: number,
    hasTitle: boolean,
  ): number => {
    return computeGaugeSize({
      widthInPx,
      heightInPx,
      hasTitle,
      isEditMode: false,
    });
  };

  test("a square tile keeps the size it always had", () => {
    for (const side of [230, 310, 390, 470]) {
      for (const hasTitle of [true, false]) {
        expect(viewedSize(side, side, hasTitle)).toBe(oldSize(side, side));
      }
    }
  });

  test("a tall, narrow tile is held by its width, as before", () => {
    expect(viewedSize(230, 470, true)).toBe(206);
    expect(viewedSize(150, 390, false)).toBe(126);
  });

  test("a phone's stacked gauge - the board's width, 230px tall - fits its height, status included", () => {
    for (const width of [300, 358, 374, 480]) {
      const gaugeSize: number = viewedSize(width, 230, true);

      expect(
        computeGaugeContentHeightInPx({ gaugeSize, hasTitle: true }),
      ).toBeLessThanOrEqual(room(230));
      // The old rule drew it too big for the tile.
      expect(
        computeGaugeContentHeightInPx({
          gaugeSize: oldSize(width, 230),
          hasTitle: true,
        }),
      ).toBeGreaterThan(room(230));
    }
  });

  test("it is the largest size that fits: one px more would not", () => {
    for (const [width, height, hasTitle] of [
      [374, 230, true],
      [374, 230, false],
      [600, 150, true],
      [900, 310, true],
      [150, 150, true],
    ] as Array<[number, number, boolean]>) {
      const gaugeSize: number = viewedSize(width, height, hasTitle);

      if (gaugeSize === width - 24 || gaugeSize === GAUGE_MIN_SIZE_IN_PX) {
        continue;
      }

      expect(
        computeGaugeContentHeightInPx({ gaugeSize, hasTitle }),
      ).toBeLessThanOrEqual(room(height));
      expect(
        computeGaugeContentHeightInPx({ gaugeSize: gaugeSize + 1, hasTitle }),
      ).toBeGreaterThan(room(height));
    }
  });

  test("a gauge without a title has the title's line for itself", () => {
    expect(viewedSize(374, 230, false)).toBeGreaterThan(
      viewedSize(374, 230, true),
    );
  });

  /*
   * The smallest a gauge can be made: two columns by two rows, which is 129
   * by 150px beside the side menu on a laptop, 150 by 150px on a public
   * page. The floor was 96px, and a gauge of that size was 8px too tall for
   * the smaller of them while its board is edited (issue #22008).
   */
  test("two columns by two rows on a laptop hold the title, the arc and the status, viewed and edited", () => {
    for (const width of [129, 150]) {
      for (const hasTitle of [true, false]) {
        for (const isEditMode of [false, true]) {
          const gaugeSize: number = computeGaugeSize({
            widthInPx: width,
            heightInPx: 150,
            hasTitle,
            isEditMode,
          });

          expect(
            computeGaugeContentHeightInPx({ gaugeSize, hasTitle }),
          ).toBeLessThanOrEqual(
            150 -
              (isEditMode
                ? GAUGE_EDITED_CARD_CHROME_HEIGHT_IN_PX
                : GAUGE_CARD_CHROME_HEIGHT_IN_PX) -
              GAUGE_VIEW_PADDING_HEIGHT_IN_PX,
          );
          expect(gaugeSize).toBeGreaterThan(GAUGE_MIN_SIZE_IN_PX);
        }
      }
    }
  });

  test("while the board is edited the drag bar takes its height off the gauge, not off the title", () => {
    expect(GAUGE_EDITED_CARD_CHROME_HEIGHT_IN_PX).toBeGreaterThan(
      GAUGE_CARD_CHROME_HEIGHT_IN_PX,
    );
    expect(
      computeGaugeSize({
        widthInPx: 358,
        heightInPx: 230,
        hasTitle: true,
        isEditMode: true,
      }),
    ).toBeLessThan(viewedSize(358, 230, true));

    // Where the width decides, the bar changes nothing.
    expect(
      computeGaugeSize({
        widthInPx: 230,
        heightInPx: 470,
        hasTitle: true,
        isEditMode: true,
      }),
    ).toBe(viewedSize(230, 470, true));
  });

  test("never under 80px, whatever the tile", () => {
    expect(GAUGE_MIN_SIZE_IN_PX).toBe(80);

    for (const [width, height] of [
      [50, 50],
      [400, 60],
      [0, 0],
      [Number.NaN, 230],
    ] as Array<[number, number]>) {
      expect(viewedSize(width, height, true)).toBe(GAUGE_MIN_SIZE_IN_PX);
    }
  });

  test("the need only grows with the size, so halving finds the largest fit", () => {
    for (const hasTitle of [true, false]) {
      let previous: number = 0;

      for (
        let gaugeSize: number = GAUGE_MIN_SIZE_IN_PX;
        gaugeSize <= 600;
        gaugeSize++
      ) {
        const need: number = computeGaugeContentHeightInPx({
          gaugeSize,
          hasTitle,
        });

        expect(need).toBeGreaterThan(previous);
        previous = need;
      }
    }
  });

  test("the value's font and the arc's stroke keep their floors", () => {
    expect(computeGaugeValueFontPx(40)).toBe(22);
    expect(computeGaugeValueFontPx(200)).toBeCloseTo(44, 10);
    expect(computeGaugeStrokeWidth(40)).toBe(7);
    expect(computeGaugeStrokeWidth(200)).toBeCloseTo(12, 10);
  });
});

/*
 * The min and max labels under the arc's two ends, and the status under the
 * value between them. In a tile with height to spare the labels are a line
 * of their own; in a small one the two share a line, and "0.00%", "HEALTHY"
 * and "100.00%" were written over each other (issue #22008).
 */
describe("areGaugeBoundsClearOfStatus", () => {
  const PERCENT: { minLabel: string; maxLabel: string; statusLabel: string } = {
    minLabel: "0.00%",
    maxLabel: "100.00%",
    statusLabel: "HEALTHY",
  };

  const areClear: (data: {
    widthInPx: number;
    heightInPx: number;
    isEditMode?: boolean | undefined;
    labels?: typeof PERCENT | undefined;
  }) => boolean = (data: {
    widthInPx: number;
    heightInPx: number;
    isEditMode?: boolean | undefined;
    labels?: typeof PERCENT | undefined;
  }): boolean => {
    const isEditMode: boolean = Boolean(data.isEditMode);

    return areGaugeBoundsClearOfStatus({
      gaugeSize: computeGaugeSize({
        widthInPx: data.widthInPx,
        heightInPx: data.heightInPx,
        hasTitle: true,
        isEditMode,
      }),
      widthInPx: data.widthInPx,
      heightInPx: data.heightInPx,
      hasTitle: true,
      isEditMode,
      ...(data.labels ?? PERCENT),
    });
  };

  test("a tile two columns wide and two rows tall has no room for long labels beside the status", () => {
    expect(areClear({ widthInPx: 129, heightInPx: 150 })).toBe(false);
    expect(
      areClear({ widthInPx: 129, heightInPx: 150, isEditMode: true }),
    ).toBe(false);
  });

  test("short ones fit there, so they are kept", () => {
    expect(
      areClear({
        widthInPx: 129,
        heightInPx: 150,
        labels: { minLabel: "0", maxLabel: "9", statusLabel: "OK" },
      }),
    ).toBe(true);
  });

  test("a status as long as a language makes it is what decides", () => {
    const labels: { minLabel: string; maxLabel: string } = {
      minLabel: "0%",
      maxLabel: "100%",
    };

    expect(
      areClear({
        widthInPx: 199,
        heightInPx: 150,
        labels: { ...labels, statusLabel: "OK" },
      }),
    ).toBe(true);
    expect(
      areClear({
        widthInPx: 199,
        heightInPx: 150,
        labels: { ...labels, statusLabel: "FUNCIONANDO" },
      }),
    ).toBe(false);
  });

  test("with height to spare they are a line of their own, whatever the status says", () => {
    for (const [widthInPx, heightInPx] of [
      [230, 230],
      [308, 201],
      [358, 230],
      [470, 470],
    ] as Array<[number, number]>) {
      expect([widthInPx, areClear({ widthInPx, heightInPx })]).toEqual([
        widthInPx,
        true,
      ]);
    }
  });

  test("on a line of their own they still need room beside each other", () => {
    // Two of a laptop's columns: "0.00%100.00%", and past the tile's edge.
    expect(areClear({ widthInPx: 129, heightInPx: 310 })).toBe(false);
    expect(
      areClear({
        widthInPx: 129,
        heightInPx: 310,
        labels: { minLabel: "0%", maxLabel: "100%", statusLabel: "HEALTHY" },
      }),
    ).toBe(true);
  });
});
