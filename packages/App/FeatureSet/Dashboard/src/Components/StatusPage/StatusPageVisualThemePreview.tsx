import StatusPageVisualTheme from "Common/Types/StatusPage/StatusPageVisualTheme";
import React, { FunctionComponent, ReactElement } from "react";
import {
  PUBLIC_PAGE_THEME_PREVIEW_EDGE,
  PUBLIC_PAGE_THEME_PREVIEW_SELECTED_EDGE,
} from "../PublicPageTheme/PublicPageThemeCopy";
import {
  PUBLIC_PAGE_THEME_PREVIEW_HEIGHT,
  PUBLIC_PAGE_THEME_PREVIEW_WIDTH,
} from "../PublicPageTheme/PublicPageThemePreview";

/*
 * Miniature SVG silhouette for each curated Status Page visual theme, shown
 * beside each radio option on the Appearance page. Uses plain hex colors so
 * the Dashboard's own dark mode never distorts the theme preview.
 */

export interface ComponentProps {
  visualTheme: StatusPageVisualTheme;
  isSelected: boolean;
}

const WIDTH: number = PUBLIC_PAGE_THEME_PREVIEW_WIDTH;
const HEIGHT: number = PUBLIC_PAGE_THEME_PREVIEW_HEIGHT;

const StatusPageVisualThemePreview: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const frameStroke: string = props.isSelected
    ? PUBLIC_PAGE_THEME_PREVIEW_SELECTED_EDGE
    : PUBLIC_PAGE_THEME_PREVIEW_EDGE;

  const renderScene: () => ReactElement = (): ReactElement => {
    switch (props.visualTheme) {
      case StatusPageVisualTheme.Bold:
        return (
          <>
            <rect width={WIDTH} height={HEIGHT} fill="#f1f5f9" />
            <rect width={WIDTH} height={11} fill="#ffffff" />
            <line x1={0} y1={11} x2={WIDTH} y2={11} stroke="#e2e8f0" />
            <rect x={7} y={4} width={14} height={3} rx={1.5} fill="#0f172a" />
            {/* Vibrant full-color status hero banner */}
            <rect x={6} y={14} width={60} height={11} rx={3} fill="#059669" />
            <circle cx={11.5} cy={19.5} r={2.4} fill="#ffffff" opacity={0.3} />
            <rect
              x={16}
              y={18.2}
              width={24}
              height={2.6}
              rx={1.3}
              fill="#ffffff"
            />
            {/* Bold rounded service card */}
            <rect
              x={6}
              y={28}
              width={60}
              height={14}
              rx={3.5}
              fill="#ffffff"
              stroke="#cbd5e1"
            />
            <rect
              x={10}
              y={32}
              width={52}
              height={5.5}
              rx={1.5}
              fill="#10b981"
            />
          </>
        );

      case StatusPageVisualTheme.Minimal:
        return (
          <>
            <rect width={WIDTH} height={HEIGHT} fill="#ffffff" />
            <line x1={0} y1={11} x2={WIDTH} y2={11} stroke="#e4e4e7" />
            <rect x={7} y={4} width={14} height={3} rx={1.5} fill="#18181b" />
            {/* Editorial borderless hero with bottom rule */}
            <circle cx={10} cy={19} r={2.2} fill="#10b981" />
            <rect
              x={15}
              y={17.5}
              width={28}
              height={3}
              rx={1.5}
              fill="#18181b"
            />
            <line x1={6} y1={25} x2={66} y2={25} stroke="#e4e4e7" />
            {/* Hairline bordered flat card */}
            <rect
              x={6.5}
              y={28.5}
              width={59}
              height={13}
              rx={2}
              fill="#ffffff"
              stroke="#e4e4e7"
            />
            <rect x={10} y={33} width={52} height={4.5} rx={1} fill="#10b981" />
          </>
        );

      case StatusPageVisualTheme.Compact:
        return (
          <>
            <rect width={WIDTH} height={HEIGHT} fill="#f8fafc" />
            <rect width={WIDTH} height={9} fill="#ffffff" />
            <line x1={0} y1={9} x2={WIDTH} y2={9} stroke="#e2e8f0" />
            <rect
              x={7}
              y={3}
              width={12}
              height={2.5}
              rx={1.25}
              fill="#111827"
            />
            {/* Compact single-row hero */}
            <rect
              x={6}
              y={12}
              width={60}
              height={7}
              rx={2}
              fill="#ecfdf5"
              stroke="#a7f3d0"
            />
            <circle cx={10} cy={15.5} r={1.8} fill="#10b981" />
            <rect x={14} y={14.5} width={22} height={2} rx={1} fill="#065f46" />
            {/* Dense stacked service rows */}
            <rect
              x={6}
              y={21.5}
              width={60}
              height={9.5}
              rx={2}
              fill="#ffffff"
              stroke="#e2e8f0"
            />
            <rect x={9} y={25.5} width={54} height={3} rx={1} fill="#10b981" />
            <rect
              x={6}
              y={33}
              width={60}
              height={9.5}
              rx={2}
              fill="#ffffff"
              stroke="#e2e8f0"
            />
            <rect x={9} y={37} width={54} height={3} rx={1} fill="#10b981" />
          </>
        );

      case StatusPageVisualTheme.Modern:
      default:
        return (
          <>
            <rect width={WIDTH} height={HEIGHT} fill="#f8fafc" />
            <rect width={WIDTH} height={11} fill="#ffffff" />
            <line x1={0} y1={11} x2={WIDTH} y2={11} stroke="#e2e8f0" />
            <rect x={7} y={4} width={14} height={3} rx={1.5} fill="#111827" />
            {/* Soft-tinted ambient status hero with halo emblem */}
            <rect
              x={6}
              y={14}
              width={60}
              height={11}
              rx={3}
              fill="#ecfdf5"
              stroke="#a7f3d0"
            />
            <circle cx={12} cy={19.5} r={3.2} fill="#10b981" opacity={0.2} />
            <circle cx={12} cy={19.5} r={1.9} fill="#10b981" />
            <rect
              x={17.5}
              y={18.2}
              width={23}
              height={2.6}
              rx={1.3}
              fill="#111827"
            />
            {/* Elevated bordered service card */}
            <rect
              x={6}
              y={28}
              width={60}
              height={14}
              rx={3}
              fill="#ffffff"
              stroke="#e2e8f0"
            />
            <rect
              x={10}
              y={32.5}
              width={52}
              height={5}
              rx={1.5}
              fill="#10b981"
            />
          </>
        );
    }
  };

  return (
    <svg
      width={WIDTH}
      height={HEIGHT}
      viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
      aria-hidden="true"
      className="flex-shrink-0 rounded-md"
    >
      <g>{renderScene()}</g>
      <rect
        x={0.5}
        y={0.5}
        width={WIDTH - 1}
        height={HEIGHT - 1}
        rx={5.5}
        fill="none"
        stroke={frameStroke}
        strokeWidth={props.isSelected ? 1.5 : 1}
      />
    </svg>
  );
};

export default StatusPageVisualThemePreview;
