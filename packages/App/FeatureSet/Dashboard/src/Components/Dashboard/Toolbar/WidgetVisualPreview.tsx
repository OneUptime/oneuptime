import React, { FunctionComponent, ReactElement } from "react";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";

export type WidgetVisualPreviewKind =
  | "line"
  | "bar"
  | "gauge"
  | "kpi"
  | "logs"
  | "trace"
  | "table"
  | "text"
  | "clock"
  | "code"
  | "funnel"
  | "flow"
  | "map";

export function getWidgetVisualPreviewKind(
  type: DashboardComponentType,
): WidgetVisualPreviewKind {
  switch (type) {
    case DashboardComponentType.Chart:
    case DashboardComponentType.DataSourceChart:
    case DashboardComponentType.Slo:
    case DashboardComponentType.CloudCost:
      return "line";
    case DashboardComponentType.LogChart:
    case DashboardComponentType.TraceChart:
      return "bar";
    case DashboardComponentType.Gauge:
    case DashboardComponentType.DataSourceGauge:
      return "gauge";
    case DashboardComponentType.Value:
    case DashboardComponentType.DataSourceValue:
      return "kpi";
    case DashboardComponentType.LogStream:
      return "logs";
    case DashboardComponentType.TraceList:
      return "trace";
    case DashboardComponentType.Text:
      return "text";
    case DashboardComponentType.Clock:
      return "clock";
    case DashboardComponentType.Html:
      return "code";
    case DashboardComponentType.ProductAnalyticsFunnel:
      return "funnel";
    case DashboardComponentType.SecurityEventsFlow:
      return "flow";
    case DashboardComponentType.NetworkMap:
      return "map";
    default:
      return "table";
  }
}

export interface WidgetVisualPreviewProps {
  type: DashboardComponentType;
  accentClassName?: string | undefined;
  className?: string | undefined;
}

/*
 * Lightweight, theme-safe miniature SVG visual previews for widget cards in
 * AddWidgetModal and empty-canvas starter presets. Uses currentColor and
 * standard Tailwind surface/border tokens remapped in Theme.css (no dark:
 * variants, no inline English text).
 */
const WidgetVisualPreview: FunctionComponent<WidgetVisualPreviewProps> = (
  props: WidgetVisualPreviewProps,
): ReactElement => {
  const kind: WidgetVisualPreviewKind = getWidgetVisualPreviewKind(props.type);
  const accentClassName: string = props.accentClassName || "text-indigo-500";

  const renderGraphic: () => ReactElement = (): ReactElement => {
    switch (kind) {
      case "line":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <line
              x1="6"
              y1="12"
              x2="114"
              y2="12"
              stroke="currentColor"
              strokeOpacity="0.12"
              strokeWidth="1"
            />
            <line
              x1="6"
              y1="24"
              x2="114"
              y2="24"
              stroke="currentColor"
              strokeOpacity="0.12"
              strokeWidth="1"
            />
            <line
              x1="6"
              y1="36"
              x2="114"
              y2="36"
              stroke="currentColor"
              strokeOpacity="0.18"
              strokeWidth="1"
            />
            <path
              d="M8 31 L24 26 L40 29 L56 17 L72 21 L88 12 L104 15 L112 9 L112 36 L8 36 Z"
              fill="currentColor"
              fillOpacity="0.14"
            />
            <path
              d="M8 31 L24 26 L40 29 L56 17 L72 21 L88 12 L104 15 L112 9"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <circle cx="88" cy="12" r="2.2" fill="currentColor" />
            <circle cx="112" cy="9" r="2.4" fill="currentColor" />
          </svg>
        );

      case "bar":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <line
              x1="8"
              y1="37"
              x2="112"
              y2="37"
              stroke="currentColor"
              strokeOpacity="0.18"
              strokeWidth="1"
            />
            {[
              { x: 12, low: 12, mid: 6 },
              { x: 24, low: 17, mid: 7 },
              { x: 36, low: 10, mid: 4 },
              { x: 48, low: 20, mid: 8 },
              { x: 60, low: 14, mid: 5 },
              { x: 72, low: 22, mid: 7 },
              { x: 84, low: 16, mid: 6 },
              { x: 96, low: 12, mid: 5 },
            ].map((bar: { x: number; low: number; mid: number }) => {
              const lowY: number = 36 - bar.low;
              const midY: number = lowY - bar.mid - 1;
              return (
                <g key={bar.x}>
                  <rect
                    x={bar.x}
                    y={lowY}
                    width="8"
                    height={bar.low}
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.72"
                  />
                  <rect
                    x={bar.x}
                    y={midY}
                    width="8"
                    height={bar.mid}
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.32"
                  />
                </g>
              );
            })}
          </svg>
        );

      case "gauge":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <path
              d="M36 35 A 24 24 0 0 1 84 35"
              stroke="currentColor"
              strokeOpacity="0.18"
              strokeWidth="5"
              strokeLinecap="round"
            />
            <path
              d="M36 35 A 24 24 0 0 1 76 17"
              stroke="currentColor"
              strokeWidth="5"
              strokeLinecap="round"
            />
            <line
              x1="60"
              y1="35"
              x2="72"
              y2="20"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
            />
            <circle cx="60" cy="35" r="3" fill="currentColor" />
          </svg>
        );

      case "kpi":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="12"
              y="8"
              width="32"
              height="4"
              rx="2"
              fill="currentColor"
              fillOpacity="0.25"
            />
            <rect
              x="12"
              y="17"
              width="48"
              height="12"
              rx="3"
              fill="currentColor"
              fillOpacity="0.85"
            />
            <rect
              x="12"
              y="33"
              width="24"
              height="4"
              rx="2"
              fill="currentColor"
              fillOpacity="0.35"
            />
            <path
              d="M72 32 L82 28 L91 30 L100 21 L108 17"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <circle cx="108" cy="17" r="2.2" fill="currentColor" />
          </svg>
        );

      case "logs":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            {[
              { y: 8, w: 68, dotOpacity: 0.9 },
              { y: 17, w: 54, dotOpacity: 0.45 },
              { y: 26, w: 74, dotOpacity: 0.7 },
              { y: 35, w: 46, dotOpacity: 0.45 },
            ].map((row: { y: number; w: number; dotOpacity: number }) => {
              return (
                <g key={row.y}>
                  <circle
                    cx="12"
                    cy={row.y + 2}
                    r="2.2"
                    fill="currentColor"
                    fillOpacity={row.dotOpacity}
                  />
                  <rect
                    x="19"
                    y={row.y}
                    width="14"
                    height="4"
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.24"
                  />
                  <rect
                    x="37"
                    y={row.y}
                    width={row.w}
                    height="4"
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.52"
                  />
                </g>
              );
            })}
          </svg>
        );

      case "trace":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="10"
              y="7"
              width="98"
              height="5"
              rx="2"
              fill="currentColor"
              fillOpacity="0.82"
            />
            <rect
              x="22"
              y="16"
              width="46"
              height="5"
              rx="2"
              fill="currentColor"
              fillOpacity="0.55"
            />
            <rect
              x="54"
              y="25"
              width="38"
              height="5"
              rx="2"
              fill="currentColor"
              fillOpacity="0.4"
            />
            <rect
              x="76"
              y="34"
              width="28"
              height="5"
              rx="2"
              fill="currentColor"
              fillOpacity="0.65"
            />
          </svg>
        );

      case "text":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="12"
              y="9"
              width="46"
              height="6"
              rx="2"
              fill="currentColor"
              fillOpacity="0.8"
            />
            <rect
              x="12"
              y="20"
              width="92"
              height="4"
              rx="1.5"
              fill="currentColor"
              fillOpacity="0.32"
            />
            <rect
              x="12"
              y="28"
              width="78"
              height="4"
              rx="1.5"
              fill="currentColor"
              fillOpacity="0.32"
            />
            <rect
              x="12"
              y="36"
              width="52"
              height="4"
              rx="1.5"
              fill="currentColor"
              fillOpacity="0.22"
            />
          </svg>
        );

      case "clock":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <circle
              cx="60"
              cy="22"
              r="15"
              stroke="currentColor"
              strokeOpacity="0.3"
              strokeWidth="2"
            />
            <path
              d="M60 13 V22 L67 26"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <circle cx="60" cy="22" r="2" fill="currentColor" />
          </svg>
        );

      case "code":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <path
              d="M42 15 L34 22 L42 29"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <path
              d="M78 15 L86 22 L78 29"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            <line
              x1="64"
              y1="13"
              x2="56"
              y2="31"
              stroke="currentColor"
              strokeOpacity="0.65"
              strokeWidth="2"
              strokeLinecap="round"
            />
          </svg>
        );

      case "funnel":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="14"
              y="7"
              width="92"
              height="6"
              rx="2"
              fill="currentColor"
              fillOpacity="0.82"
            />
            <rect
              x="24"
              y="16"
              width="72"
              height="6"
              rx="2"
              fill="currentColor"
              fillOpacity="0.6"
            />
            <rect
              x="36"
              y="25"
              width="48"
              height="6"
              rx="2"
              fill="currentColor"
              fillOpacity="0.42"
            />
            <rect
              x="46"
              y="34"
              width="28"
              height="5"
              rx="2"
              fill="currentColor"
              fillOpacity="0.28"
            />
          </svg>
        );

      case "flow":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="12"
              y="8"
              width="6"
              height="28"
              rx="2"
              fill="currentColor"
              fillOpacity="0.78"
            />
            <rect
              x="57"
              y="10"
              width="6"
              height="12"
              rx="2"
              fill="currentColor"
              fillOpacity="0.6"
            />
            <rect
              x="57"
              y="26"
              width="6"
              height="10"
              rx="2"
              fill="currentColor"
              fillOpacity="0.45"
            />
            <rect
              x="102"
              y="8"
              width="6"
              height="28"
              rx="2"
              fill="currentColor"
              fillOpacity="0.78"
            />
            <path
              d="M18 15 C 36 15, 38 16, 57 16"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="4"
            />
            <path
              d="M18 28 C 36 28, 38 31, 57 31"
              stroke="currentColor"
              strokeOpacity="0.25"
              strokeWidth="4"
            />
            <path
              d="M63 16 C 82 16, 84 15, 102 15"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="4"
            />
            <path
              d="M63 31 C 82 31, 84 29, 102 29"
              stroke="currentColor"
              strokeOpacity="0.25"
              strokeWidth="4"
            />
          </svg>
        );

      case "map":
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <line
              x1="28"
              y1="24"
              x2="60"
              y2="14"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="1.5"
            />
            <line
              x1="60"
              y1="14"
              x2="92"
              y2="22"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="1.5"
            />
            <line
              x1="28"
              y1="24"
              x2="60"
              y2="33"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="1.5"
            />
            <line
              x1="60"
              y1="33"
              x2="92"
              y2="22"
              stroke="currentColor"
              strokeOpacity="0.35"
              strokeWidth="1.5"
            />
            <circle cx="28" cy="24" r="4" fill="currentColor" />
            <circle
              cx="60"
              cy="14"
              r="4"
              fill="currentColor"
              fillOpacity="0.75"
            />
            <circle
              cx="60"
              cy="33"
              r="3.5"
              fill="currentColor"
              fillOpacity="0.55"
            />
            <circle cx="92" cy="22" r="4" fill="currentColor" />
          </svg>
        );

      case "table":
      default:
        return (
          <svg
            viewBox="0 0 120 44"
            className={`h-full w-full ${accentClassName}`}
            fill="none"
            aria-hidden="true"
          >
            <rect
              x="10"
              y="7"
              width="100"
              height="6"
              rx="1.5"
              fill="currentColor"
              fillOpacity="0.22"
            />
            {[18, 27, 36].map((y: number, index: number) => {
              return (
                <g key={y}>
                  <circle
                    cx="15"
                    cy={y + 2}
                    r="2"
                    fill="currentColor"
                    fillOpacity={index === 0 ? 0.85 : 0.45}
                  />
                  <rect
                    x="22"
                    y={y}
                    width={index === 1 ? 38 : 48}
                    height="4"
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.48"
                  />
                  <rect
                    x="78"
                    y={y}
                    width="28"
                    height="4"
                    rx="1.5"
                    fill="currentColor"
                    fillOpacity="0.25"
                  />
                </g>
              );
            })}
          </svg>
        );
    }
  };

  return (
    <div
      data-testid={`widget-preview-${props.type}`}
      data-preview-kind={kind}
      aria-hidden="true"
      className={`h-12 w-full overflow-hidden rounded-md border border-gray-100 bg-gray-50 px-1.5 py-1 ${
        props.className || ""
      }`}
    >
      {renderGraphic()}
    </div>
  );
};

export default WidgetVisualPreview;
