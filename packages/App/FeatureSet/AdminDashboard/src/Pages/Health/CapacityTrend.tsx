import OneUptimeDate from "Common/Types/Date";
import {
  INSTANCE_CAPACITY_TREND_DAYS,
  InstanceCapacityTrendPoint,
  getInstanceCapacityTrendPercent,
} from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import { PluralTemplate, translationKey } from "Common/Types/Translator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  KeyboardEvent,
  PointerEvent,
  ReactElement,
  useState,
} from "react";

/*
 * A LIMIT'S LAST 30 DAYS, AND WHEN IT RUNS OUT (#12799).
 *
 * A line of how close the limit was, a point every six hours - its share
 * of its limit where it has one, so a limit raised in the month reads
 * right - beside the sentence that says when it runs out. One series, so
 * no legend: the row names it. Hovering, or the arrow keys once it has
 * focus, reads a point's value and time; its accessible name says where
 * the month began and ended. OneUptime Health > Capacity draws one a
 * limit, and the ClickHouse page one a disk.
 */

export const CAPACITY_TREND_COPY: {
  lastDays: PluralTemplate;
  days: PluralTemplate;
  range: string;
  rangeOfLimit: string;
  point: string;
} = {
  lastDays: {
    one: "Last {{count}} day",
    other: "Last {{count}} days",
  },
  // How long the line runs, in its range's words: "Last 30 days: ...".
  days: {
    one: "{{count}} day",
    other: "{{count}} days",
  },
  rangeOfLimit: translationKey(
    "Last {{days}}: from {{from}} to {{to}} of its limit.",
  ),
  range: translationKey("Last {{days}}: from {{from}} to {{to}}."),
  point: translationKey("{{value}} on {{time}}"),
};

const WIDTH: number = 160;
const HEIGHT: number = 36;
// Room for the end dot and its ring, so neither is cut at an edge.
const INSET: number = 5;

// The line's hue, and its wash: indigo-500 (validated on white).
const LINE_COLOR: string = "#6366f1";

interface PlottedPoint {
  x: number;
  y: number;
  point: InstanceCapacityTrendPoint;
  // Its share of its limit, in percent, or its value where a point has no limit.
  value: number;
}

export interface CapacityTrendProps {
  points: Array<InstanceCapacityTrendPoint>;
  // A value as its unit writes it, for a limit drawn as values.
  formatValue: (value: number) => string;
  // A share as the reader's language writes one.
  formatPercent: (percent: number) => string;
  dataTestId?: string | undefined;
}

// Shares when every point has its limit, values otherwise.
export function getCapacityTrendPlot(
  points: Array<InstanceCapacityTrendPoint>,
): {
  isShare: boolean;
  plotted: Array<PlottedPoint>;
} {
  const sorted: Array<InstanceCapacityTrendPoint> = [...points]
    .filter((point: InstanceCapacityTrendPoint): boolean => {
      return Number.isFinite(point.time) && Number.isFinite(point.value);
    })
    .sort(
      (
        first: InstanceCapacityTrendPoint,
        second: InstanceCapacityTrendPoint,
      ): number => {
        return first.time - second.time;
      },
    );
  const isShare: boolean =
    sorted.length > 0 &&
    sorted.every((point: InstanceCapacityTrendPoint): boolean => {
      return getInstanceCapacityTrendPercent(point) !== null;
    });
  const values: Array<number> = sorted.map(
    (point: InstanceCapacityTrendPoint): number => {
      return isShare ? getInstanceCapacityTrendPercent(point)! : point.value;
    },
  );

  // A share is drawn against its limit, at the top; a value against its highest.
  const top: number = Math.max(isShare ? 100 : 0, ...values, 0) || 1;
  const first: number = sorted[0]?.time ?? 0;
  const span: number = (sorted[sorted.length - 1]?.time ?? 0) - first;

  return {
    isShare: isShare,
    plotted: sorted.map(
      (point: InstanceCapacityTrendPoint, index: number): PlottedPoint => {
        const value: number = values[index]!;

        return {
          x:
            span > 0
              ? INSET + ((point.time - first) / span) * (WIDTH - INSET * 2)
              : WIDTH - INSET,
          y: HEIGHT - INSET - (Math.max(value, 0) / top) * (HEIGHT - INSET * 2),
          point: point,
          value: value,
        };
      },
    ),
  };
}

const CapacityTrend: FunctionComponent<CapacityTrendProps> = (
  props: CapacityTrendProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [activeIndex, setActiveIndex] = useState<number | null>(null);
  const {
    isShare,
    plotted,
  }: { isShare: boolean; plotted: Array<PlottedPoint> } = getCapacityTrendPlot(
    props.points,
  );

  if (plotted.length === 0) {
    return <></>;
  }

  const format: (value: number) => string = (value: number): string => {
    return isShare ? props.formatPercent(value) : props.formatValue(value);
  };
  const last: PlottedPoint = plotted[plotted.length - 1]!;
  const days: string = translator.translatePlural(
    CAPACITY_TREND_COPY.lastDays,
    INSTANCE_CAPACITY_TREND_DAYS,
  );
  const label: string = translator.translateTemplate(
    isShare ? CAPACITY_TREND_COPY.rangeOfLimit : CAPACITY_TREND_COPY.range,
    {
      days: translator.translatePlural(
        CAPACITY_TREND_COPY.days,
        INSTANCE_CAPACITY_TREND_DAYS,
      ),
      from: format(plotted[0]!.value),
      to: format(last.value),
    },
  );
  const active: PlottedPoint | null =
    activeIndex !== null ? plotted[activeIndex] ?? null : null;
  const line: string = plotted
    .map((plottedPoint: PlottedPoint): string => {
      return `${plottedPoint.x.toFixed(1)},${plottedPoint.y.toFixed(1)}`;
    })
    .join(" ");
  const baseline: number = HEIGHT - INSET;
  const wash: string = `${plotted[0]!.x.toFixed(1)},${baseline} ${line} ${last.x.toFixed(1)},${baseline}`;

  const nearestIndex: (x: number) => number = (x: number): number => {
    let nearest: number = 0;

    plotted.forEach((plottedPoint: PlottedPoint, index: number): void => {
      if (Math.abs(plottedPoint.x - x) < Math.abs(plotted[nearest]!.x - x)) {
        nearest = index;
      }
    });

    return nearest;
  };

  const handlePointerMove: (event: PointerEvent<SVGSVGElement>) => void = (
    event: PointerEvent<SVGSVGElement>,
  ): void => {
    const box: DOMRect = event.currentTarget.getBoundingClientRect();

    if (box.width > 0) {
      setActiveIndex(
        nearestIndex(((event.clientX - box.left) / box.width) * WIDTH),
      );
    }
  };

  const handleKeyDown: (event: KeyboardEvent<SVGSVGElement>) => void = (
    event: KeyboardEvent<SVGSVGElement>,
  ): void => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
      return;
    }

    event.preventDefault();

    const from: number = activeIndex ?? plotted.length - 1;
    const step: number = event.key === "ArrowLeft" ? -1 : 1;

    setActiveIndex(Math.min(Math.max(from + step, 0), plotted.length - 1));
  };

  return (
    <div
      className="flex min-w-0 flex-col gap-0.5"
      data-testid={props.dataTestId || "capacity-trend"}
    >
      <svg
        width={WIDTH}
        height={HEIGHT}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        role="img"
        aria-label={label}
        tabIndex={0}
        className="flex-shrink-0 rounded focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        onPointerMove={handlePointerMove}
        onPointerLeave={(): void => {
          setActiveIndex(null);
        }}
        onBlur={(): void => {
          setActiveIndex(null);
        }}
        onKeyDown={handleKeyDown}
      >
        <title>{label}</title>
        {/* The limit, for a line drawn as its share of it. */}
        {isShare ? (
          <line
            x1={0}
            x2={WIDTH}
            y1={INSET}
            y2={INSET}
            stroke="#e5e7eb"
            strokeWidth={1}
          />
        ) : (
          <></>
        )}
        <line
          x1={0}
          x2={WIDTH}
          y1={baseline}
          y2={baseline}
          stroke="#e5e7eb"
          strokeWidth={1}
        />
        {plotted.length > 1 ? (
          <>
            <polygon points={wash} fill={LINE_COLOR} fillOpacity={0.1} />
            <polyline
              points={line}
              fill="none"
              stroke={LINE_COLOR}
              strokeWidth={2}
              strokeLinejoin="round"
              strokeLinecap="round"
            />
          </>
        ) : (
          <></>
        )}
        {active ? (
          <line
            x1={active.x}
            x2={active.x}
            y1={0}
            y2={HEIGHT}
            stroke="#9ca3af"
            strokeWidth={1}
          />
        ) : (
          <></>
        )}
        <circle
          cx={(active || last).x}
          cy={(active || last).y}
          r={4}
          fill={LINE_COLOR}
          stroke="#ffffff"
          strokeWidth={2}
        />
      </svg>
      {/* The point read, or the range, in words: never the line's colour alone. */}
      <p
        className="text-xs text-gray-500 tabular-nums"
        aria-live="polite"
        data-testid="capacity-trend-reading"
      >
        {active
          ? translator.translateTemplate(CAPACITY_TREND_COPY.point, {
              value: format(active.value),
              time: OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                new Date(active.point.time),
              ),
            })
          : days}
      </p>
    </div>
  );
};

export default CapacityTrend;
