import React, { FunctionComponent, ReactElement } from "react";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { SITE_HEALTH_COLORS, SITE_HEALTH_TEXT_COLOR } from "./SiteHealth";
import { MapLineInk, positionAnchorDot } from "./SiteMapInk";
import {
  CONTAINER_SIDE_FACTOR,
  LABEL_FONT_SIZE,
  MARKER_HALO,
  LabelPlacement,
  MapMarker,
  PlacedMapMarker,
} from "./SiteMapViewModel";

/*
 * What a map of sites is drawn with, the same on the Network Map page and in
 * the Network Map widget: a marker, its name, and the thread from a marker
 * that had to be moved back to where it belongs.
 *
 * None of it is geography, so none of it grows with the map: every size is
 * in screen units, divided by how many of them one unit of the world takes
 * (mapScale).
 */

// What the map lies on: under a line or a name, it sets it off the land.
const SURFACE_COLOR: string = "var(--ou-surface-primary, #ffffff)";

/*
 * What a line is drawn in once it has been quietened. A hairline is too thin
 * to read a color off, and a red one beside a red marker reads as a second
 * claim about the site rather than as the bookkeeping it is.
 */
const QUIET_LINE_COLOR: string = "var(--ou-chart-tick, #6b7280)";

/*
 * The smallest marker is 17px across, which is little to aim at: it is
 * pressed and pointed at in a circle of 29px around it.
 */
const PRESS_RADIUS: number = 12;

interface HaloedLineProps {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  color: string;
  ink: MapLineInk;
  scale: number;
}

// Drawn twice, pale and wide first, so it survives a coastline.
const HaloedLine: FunctionComponent<HaloedLineProps> = (
  props: HaloedLineProps,
): ReactElement => {
  const ends: { x1: number; y1: number; x2: number; y2: number } = {
    x1: props.x1,
    y1: props.y1,
    x2: props.x2,
    y2: props.y2,
  };

  return (
    <>
      <line
        {...ends}
        stroke={SURFACE_COLOR}
        strokeWidth={props.ink.haloWidth / props.scale}
        strokeOpacity={props.ink.haloOpacity}
        strokeLinecap="round"
      />
      <line
        {...ends}
        stroke={props.color}
        strokeWidth={props.ink.width / props.scale}
        strokeOpacity={props.ink.opacity}
        strokeLinecap="round"
      />
    </>
  );
};

interface ShapeLook {
  // How far past the marker's own edge, in screen units.
  outset: number;
  fill: string;
  fillOpacity?: number | undefined;
  stroke?: string | undefined;
  strokeWidth?: number | undefined;
  strokeDasharray?: string | undefined;
}

export interface MarkerShapeProps {
  marker: MapMarker;
  scale: number;
}

/*
 * The marker itself: a disc for a place, and a rounded square, the shape of
 * the card it opens into, for a level that holds others. A shape rather than
 * a hue, so it survives a color-blind reader and a print in gray.
 *
 * Drawn in the element that is pressed, a `group`: it has no box to outline,
 * so its ring for the keyboard's focus is one of its shapes.
 */
export const MarkerShape: FunctionComponent<MarkerShapeProps> = (
  props: MarkerShapeProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { marker, scale }: MarkerShapeProps = props;
  const color: string = SITE_HEALTH_COLORS[marker.health];
  const hasCount: boolean = marker.count > 1;

  const drawShape: (look: ShapeLook) => ReactElement = ({
    outset,
    ...look
  }: ShapeLook): ReactElement => {
    if (!marker.isContainer) {
      return (
        <circle
          cx={marker.x}
          cy={marker.y}
          r={(marker.screenRadius + outset) / scale}
          {...look}
        />
      );
    }

    const side: number =
      (marker.screenRadius * CONTAINER_SIDE_FACTOR + outset * 2) / scale;
    return (
      <rect
        x={marker.x - side / 2}
        y={marker.y - side / 2}
        width={side}
        height={side}
        rx={side * 0.27}
        {...look}
      />
    );
  };

  return (
    <>
      <circle
        cx={marker.x}
        cy={marker.y}
        r={Math.max(marker.screenRadius, PRESS_RADIUS) / scale}
        fill="transparent"
      />

      {/*
       * A soft halo in the marker's own color lifts it off a pale landmass
       * and a dark one, and gives one that stands for many visible weight.
       */}
      {drawShape({
        outset: hasCount ? MARKER_HALO : MARKER_HALO - 1,
        fill: color,
        fillOpacity: 0.18,
      })}

      {drawShape({
        outset: 0,
        fill: color,
        stroke: "var(--ou-chart-marker-ring, #ffffff)",
        strokeWidth: (hasCount ? 2.5 : 2) / scale,
        /*
         * An inferred position has a dashed edge: it is where the sites of a
         * region average out, not somewhere anybody pinned.
         */
        strokeDasharray: marker.isApproximate
          ? `${5 / scale} ${3 / scale}`
          : undefined,
      })}

      {hasCount ? (
        <text
          x={marker.x}
          y={marker.y}
          dy="0.36em"
          textAnchor="middle"
          fontSize={
            (marker.screenRadius >= 14
              ? 13
              : marker.screenRadius >= 10
                ? 11
                : 10) / scale
          }
          fontWeight={700}
          fill={SITE_HEALTH_TEXT_COLOR}
          style={{ pointerEvents: "none" }}
        >
          {translator.formatNumber(marker.count)}
        </text>
      ) : (
        <></>
      )}

      <g className="opacity-0 group-focus-visible:opacity-100">
        {drawShape({
          outset: 5,
          fill: "none",
          stroke: "var(--ou-link, #4f46e5)",
          strokeWidth: 2 / scale,
        })}
      </g>
    </>
  );
};

export interface MarkerThreadProps {
  marker: PlacedMapMarker;
  ink: MapLineInk;
  scale: number;
}

/*
 * A marker moved so that no other hides it keeps a thread to a dot on the
 * exact spot: the marker is what is pressed, the dot is where it is.
 */
export const MarkerThread: FunctionComponent<MarkerThreadProps> = (
  props: MarkerThreadProps,
): ReactElement => {
  const { marker, ink, scale }: MarkerThreadProps = props;
  const color: string = ink.isColored
    ? SITE_HEALTH_COLORS[marker.health]
    : QUIET_LINE_COLOR;
  const dot: { radius: number; haloRadius: number } = positionAnchorDot(ink);

  return (
    <>
      <HaloedLine
        x1={marker.anchorX}
        y1={marker.anchorY}
        x2={marker.x}
        y2={marker.y}
        color={color}
        ink={ink}
        scale={scale}
      />
      <circle
        cx={marker.anchorX}
        cy={marker.anchorY}
        r={dot.haloRadius / scale}
        fill={SURFACE_COLOR}
        fillOpacity={ink.haloOpacity}
      />
      <circle
        cx={marker.anchorX}
        cy={marker.anchorY}
        r={dot.radius / scale}
        fill={color}
        fillOpacity={ink.opacity}
      />
    </>
  );
};

export interface MarkerNameProps {
  marker: MapMarker;
  placement: LabelPlacement;
  // The thread to a name set clear of its marker; none is drawn without it.
  threadInk: MapLineInk | null;
  scale: number;
}

/*
 * A marker's name, where resolveMarkerLabels found room for it. Its place,
 * its size and its weight are the ones that pass measured: a name drawn
 * anywhere else could lie over another.
 */
export const MarkerName: FunctionComponent<MarkerNameProps> = (
  props: MarkerNameProps,
): ReactElement => {
  const { marker, placement, threadInk, scale }: MarkerNameProps = props;

  return (
    <>
      {placement.leaderLine && threadInk ? (
        <HaloedLine
          x1={marker.x + placement.leaderLine.x1 / scale}
          y1={marker.y + placement.leaderLine.y1 / scale}
          x2={marker.x + placement.leaderLine.x2 / scale}
          y2={marker.y + placement.leaderLine.y2 / scale}
          color={QUIET_LINE_COLOR}
          ink={threadInk}
          scale={scale}
        />
      ) : (
        <></>
      )}
      <text
        data-testid="site-map-name"
        x={marker.x + placement.offsetX / scale}
        y={marker.y + placement.offsetY / scale}
        dy="0.36em"
        textAnchor={placement.textAnchor}
        fontSize={LABEL_FONT_SIZE / scale}
        fontWeight={600}
        fill="var(--ou-text-secondary, #374151)"
        stroke={SURFACE_COLOR}
        strokeWidth={3 / scale}
        strokeLinejoin="round"
        /* The stroke lies behind the letters, over whatever is under them. */
        paintOrder="stroke"
      >
        {marker.label}
      </text>
    </>
  );
};
