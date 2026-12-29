import React, { FunctionComponent, ReactElement } from "react";
import { GeometryFeature } from "./Geo/WorldGeometry";
import { MapGeometry } from "./Geo/useMapGeometry";

/*
 * What a map of sites lies on: the land, the state and province lines inside
 * it, and the lakes, drawn by the Network Map page and the Network Map widget
 * alike.
 *
 * A backdrop, not data: hidden from a screen reader, which is told what is on
 * the map, and it takes no press from the markers over it.
 */

const LAND_COLOR: string = "var(--ou-surface-quaternary, #e5e7eb)";
const LINE_COLOR: string = "var(--ou-chart-tick, #6b7280)";
// A lake is a hole in the land: what shows is what the map lies on.
const WATER_COLOR: string = "var(--ou-surface-primary, #ffffff)";

export interface ComponentProps {
  geometry: MapGeometry;
  // How many screen units one unit of the world takes (mapScale).
  scale: number;
  // Whether the pointer resting on a country names it.
  isNamed?: boolean | undefined;
}

const MapBackdrop: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { geometry, scale }: ComponentProps = props;

  return (
    <g aria-hidden="true" data-testid="site-map-backdrop">
      {(geometry.outlines || []).map(
        (feature: GeometryFeature): ReactElement => {
          return (
            <path
              key={feature.id}
              d={feature.path}
              fillRule="evenodd"
              fill={LAND_COLOR}
              stroke={LINE_COLOR}
              strokeWidth={0.6 / scale}
              strokeOpacity={0.8}
            >
              {props.isNamed ? <title>{feature.name}</title> : null}
            </path>
          );
        },
      )}

      {/*
       * Thinner and fainter than the countries' own outlines: the second
       * level of a reference frame, not a second set of countries. These are
       * open lines, the borders inside a country, so they are never filled.
       */}
      <g data-testid="site-map-subdivisions" style={{ pointerEvents: "none" }}>
        {geometry.subdivisions.map((feature: GeometryFeature): ReactElement => {
          return (
            <path
              key={feature.id}
              d={feature.path}
              fill="none"
              stroke={LINE_COLOR}
              strokeWidth={0.4 / scale}
              strokeOpacity={0.55}
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          );
        })}
      </g>

      {/*
       * Last, so that a border through a lake - the one of Michigan and
       * Wisconsin, of France and Switzerland - ends at its shore.
       */}
      <g data-testid="site-map-lakes" style={{ pointerEvents: "none" }}>
        {geometry.lakes.map((feature: GeometryFeature): ReactElement => {
          return (
            <path
              key={feature.id}
              d={feature.path}
              fillRule="evenodd"
              fill={WATER_COLOR}
              stroke={LINE_COLOR}
              strokeWidth={0.4 / scale}
              strokeOpacity={0.5}
            />
          );
        })}
      </g>
    </g>
  );
};

/*
 * Hundreds of long paths: drawn again when the frame brings in others or
 * zooms, never because the map is panned or a site changed.
 */
export default React.memo(MapBackdrop);
