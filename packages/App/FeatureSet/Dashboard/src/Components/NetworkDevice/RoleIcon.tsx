import {
  NetworkDeviceRoleIcon,
  parseNetworkDeviceRoleIcon,
} from "Common/Types/NetworkDevice/NetworkDeviceRoleIcon";
import {
  ROLE_ICON_DRAWINGS,
  ROLE_ICON_GRID,
  ROLE_ICON_STROKE_WIDTH,
  RoleIconDot,
  RoleIconDrawing,
} from "./RoleIconPaths";
import {
  TopologyNodeShape,
  TopologyShapeGeometry,
  cylinderBodyPathAt,
  cylinderCapPathAt,
  geometryForShape,
  polygonPointsAt,
} from "./TopologyNodeShape";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * Device role icons, drawn (#12555): the icon on its own, and a device as the
 * map draws it - its role's shape with the icon inside.
 *
 * Everything here draws in `currentColor` unless it is told otherwise, so a
 * table cell, the drawer and a picker tile colour an icon with a text class,
 * as they would any other icon.
 */

export interface RoleIconArtProps {
  icon: NetworkDeviceRoleIcon;
}

/**
 * An icon's lines and dots on its 24-unit grid, for inside an
 * `<svg viewBox="0 0 24 24">` or a `<symbol>` with that viewBox.
 */
export const RoleIconArt: FunctionComponent<RoleIconArtProps> = (
  props: RoleIconArtProps,
): ReactElement => {
  const drawing: RoleIconDrawing = ROLE_ICON_DRAWINGS[props.icon];
  return (
    <>
      <path
        d={drawing.pathData}
        fill="none"
        stroke="currentColor"
        strokeWidth={ROLE_ICON_STROKE_WIDTH}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      {drawing.dots.map((dot: RoleIconDot, index: number): ReactElement => {
        return (
          <circle
            key={index}
            cx={dot.cx}
            cy={dot.cy}
            r={dot.r}
            fill="currentColor"
          />
        );
      })}
    </>
  );
};

export interface RoleIconImageProps {
  icon: NetworkDeviceRoleIcon;
  // Width and height in pixels. 16 by default, the size of a line of text.
  size?: number | undefined;
  className?: string | undefined;
}

/**
 * One icon as a picture of its own, beside a role's name. Hidden from screen
 * readers: the name beside it says what it means.
 */
export const RoleIconImage: FunctionComponent<RoleIconImageProps> = (
  props: RoleIconImageProps,
): ReactElement => {
  const size: number = props.size || 16;
  return (
    <svg
      viewBox={`0 0 ${ROLE_ICON_GRID} ${ROLE_ICON_GRID}`}
      width={size}
      height={size}
      className={props.className}
      aria-hidden={true}
      focusable="false"
      data-role-icon={props.icon}
    >
      <RoleIconArt icon={props.icon} />
    </svg>
  );
};

export interface RoleNameWithIconProps {
  name: string;
  // The role's icon as stored: a key, or nothing. Anything else draws none.
  icon?: string | null | undefined;
}

/**
 * A role's name with its icon before it, as a device's role reads in the
 * device list and on a device's page. A role with no icon is its name alone.
 */
export const RoleNameWithIcon: FunctionComponent<RoleNameWithIconProps> = (
  props: RoleNameWithIconProps,
): ReactElement => {
  const icon: NetworkDeviceRoleIcon | undefined = parseNetworkDeviceRoleIcon(
    props.icon,
  );
  if (!icon) {
    return <span className="text-sm text-gray-900">{props.name}</span>;
  }
  return (
    <span className="inline-flex items-center gap-1.5 text-sm text-gray-900">
      <RoleIconImage icon={icon} className="shrink-0 text-gray-500" />
      <span>{props.name}</span>
    </span>
  );
};

export interface RoleNodePaint {
  fill: string;
  fillOpacity?: number | undefined;
  stroke: string;
  strokeWidth: number;
  // The icon's colour. The outline's when not given.
  iconColor?: string | undefined;
}

export interface RoleNodeArtProps {
  shape: TopologyNodeShape;
  icon?: NetworkDeviceRoleIcon | undefined;
  // The node's centre and size, in the units of the SVG it is drawn in.
  cx: number;
  cy: number;
  baseRadius: number;
  paint: RoleNodePaint;
}

/**
 * A device as the map draws it, inside an SVG: the shape, and the icon in the
 * room the shape gives it (TopologyNodeShape's icon square). The legend, the
 * Device Roles list and the role form's preview draw it, so all three show
 * exactly what the map does.
 */
export const RoleNodeArt: FunctionComponent<RoleNodeArtProps> = (
  props: RoleNodeArtProps,
): ReactElement => {
  const geometry: TopologyShapeGeometry = geometryForShape(
    props.shape,
    props.baseRadius,
  );
  const paint: {
    fill: string;
    fillOpacity: number | undefined;
    stroke: string;
    strokeWidth: number;
  } = {
    fill: props.paint.fill,
    fillOpacity: props.paint.fillOpacity,
    stroke: props.paint.stroke,
    strokeWidth: props.paint.strokeWidth,
  };

  let silhouette: ReactElement;
  if (geometry.points.length > 0) {
    silhouette = (
      <polygon
        points={polygonPointsAt(geometry, props.cx, props.cy)}
        strokeLinejoin="round"
        {...paint}
      />
    );
  } else if (geometry.shape === "cylinder") {
    silhouette = (
      <>
        <path d={cylinderBodyPathAt(geometry, props.cx, props.cy)} {...paint} />
        <path
          d={cylinderCapPathAt(geometry, props.cx, props.cy)}
          fill="none"
          stroke={props.paint.stroke}
          strokeWidth={props.paint.strokeWidth}
        />
      </>
    );
  } else if (geometry.shape === "circle") {
    silhouette = (
      <circle cx={props.cx} cy={props.cy} r={geometry.halfWidth} {...paint} />
    );
  } else {
    silhouette = (
      <rect
        x={props.cx - geometry.halfWidth}
        y={props.cy - geometry.halfHeight}
        width={geometry.halfWidth * 2}
        height={geometry.halfHeight * 2}
        rx={geometry.cornerRadius}
        {...paint}
      />
    );
  }

  return (
    <g data-role-node-shape={geometry.shape}>
      {silhouette}
      {props.icon ? (
        <svg
          x={props.cx - geometry.iconSize / 2}
          y={props.cy + geometry.iconOffsetY - geometry.iconSize / 2}
          width={geometry.iconSize}
          height={geometry.iconSize}
          viewBox={`0 0 ${ROLE_ICON_GRID} ${ROLE_ICON_GRID}`}
          color={props.paint.iconColor || props.paint.stroke}
          overflow="visible"
          data-role-icon={props.icon}
        >
          <RoleIconArt icon={props.icon} />
        </svg>
      ) : (
        <></>
      )}
    </g>
  );
};

export interface RoleNodePreviewProps {
  shape: TopologyNodeShape;
  icon?: NetworkDeviceRoleIcon | undefined;
  // Width and height of the picture, in pixels.
  size: number;
  className?: string | undefined;
  /*
   * What the picture shows, in the reader's words, where nothing beside it
   * says so (a table cell of its own). Hidden from screen readers when not
   * given: the words beside it say it.
   */
  label?: string | undefined;
}

// The ink the Device Roles list draws a role's preview in: the legend's.
const PREVIEW_INK: string = "currentColor";

/**
 * A role's shape and icon as a small picture of its own, in the neutral ink
 * of the map's key: outlined, never in a status colour, because a list of
 * roles says nothing about whether anything is up.
 */
export const RoleNodePreview: FunctionComponent<RoleNodePreviewProps> = (
  props: RoleNodePreviewProps,
): ReactElement => {
  /*
   * The widest silhouette is the triangle, 2.4 base radii across, and the
   * tallest the diamond, 2.3: a base radius of size / 2.6 keeps either, and
   * its outline, inside the picture.
   */
  const baseRadius: number = props.size / 2.6;
  return (
    <svg
      viewBox={`0 0 ${props.size} ${props.size}`}
      width={props.size}
      height={props.size}
      className={props.className}
      focusable="false"
      role={props.label ? "img" : undefined}
      aria-label={props.label}
      aria-hidden={props.label ? undefined : true}
    >
      <RoleNodeArt
        shape={props.shape}
        icon={props.icon}
        cx={props.size / 2}
        cy={props.size / 2}
        baseRadius={baseRadius}
        paint={{
          fill: "none",
          stroke: PREVIEW_INK,
          strokeWidth: 1.25,
          iconColor: PREVIEW_INK,
        }}
      />
    </svg>
  );
};
