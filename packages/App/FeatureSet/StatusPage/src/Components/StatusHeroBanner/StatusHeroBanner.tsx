import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import Icon, { ThickProp } from "Common/UI/Components/Icon/Icon";
import React, { CSSProperties, FunctionComponent, ReactElement } from "react";

export enum StatusHeroBannerKind {
  Operational = "operational",
  Degraded = "degraded",
  Maintenance = "maintenance",
  NotMonitored = "not-monitored",
}

export interface ComponentProps {
  id?: string | undefined;
  dataTestId?: string | undefined;
  title: string;
  uptimeLabel?: string | undefined;
  color?: Color | undefined;
  kind: StatusHeroBannerKind;
}

const DEFAULT_HERO_COLOR: string = "#10b981";
const HEX_COLOR_THREE: RegExp = /^#[0-9a-fA-F]{3}$/;
const HEX_COLOR_SIX: RegExp = /^#[0-9a-fA-F]{6}$/;

type HeroStyle = CSSProperties & {
  "--ou-hero-accent"?: string;
};

const toLinearChannel: (channel: number) => number = (
  channel: number,
): number => {
  const srgb: number = channel / 255;

  return srgb <= 0.03928 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4);
};

/*
 * WCAG 2.1 relative luminance (0 = black, 1 = white) for a #rgb / #rrggbb hex.
 * Returns null if the color string cannot be parsed.
 */
export const getRelativeLuminance: (hex: string) => number | null = (
  hex: string,
): number | null => {
  const trimmed: string = hex.trim();
  let r: number;
  let g: number;
  let b: number;

  if (HEX_COLOR_THREE.test(trimmed)) {
    r = parseInt(trimmed[1]! + trimmed[1]!, 16);
    g = parseInt(trimmed[2]! + trimmed[2]!, 16);
    b = parseInt(trimmed[3]! + trimmed[3]!, 16);
  } else if (HEX_COLOR_SIX.test(trimmed)) {
    r = parseInt(trimmed.slice(1, 3), 16);
    g = parseInt(trimmed.slice(3, 5), 16);
    b = parseInt(trimmed.slice(5, 7), 16);
  } else {
    return null;
  }

  return (
    0.2126 * toLinearChannel(r) +
    0.7152 * toLinearChannel(g) +
    0.0722 * toLinearChannel(b)
  );
};

/*
 * Choose high-contrast icon ink on the solid status badge so bright custom
 * colors like amber (#f59e0b) or yellow (#facc15) get dark ink instead of
 * washed-out white, while emerald/red/blue/gray keep crisp white ink.
 */
export const getStatusBadgeInk: (hex: string) => "light" | "dark" = (
  hex: string,
): "light" | "dark" => {
  const luminance: number | null = getRelativeLuminance(hex);

  if (luminance === null) {
    return "light";
  }

  return luminance > 0.4 ? "dark" : "light";
};

const getIconForKind: (kind: StatusHeroBannerKind) => IconProp = (
  kind: StatusHeroBannerKind,
): IconProp => {
  switch (kind) {
    case StatusHeroBannerKind.Operational:
      return IconProp.Check;
    case StatusHeroBannerKind.Maintenance:
      return IconProp.Clock;
    case StatusHeroBannerKind.NotMonitored:
      return IconProp.Minus;
    case StatusHeroBannerKind.Degraded:
    default:
      return IconProp.Alert;
  }
};

const StatusHeroBanner: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const accentColor: string = props.color
    ? props.color.toString()
    : DEFAULT_HERO_COLOR;
  const ink: "light" | "dark" = getStatusBadgeInk(accentColor);
  const inkClassName: string =
    ink === "dark" ? "status-hero-ink-dark" : "status-hero-ink-light";
  const heroStyle: HeroStyle = {
    "--ou-hero-accent": accentColor,
  };

  return (
    <div
      id={props.id}
      data-testid={props.dataTestId || "status-hero-banner"}
      data-status-kind={props.kind}
      data-badge-ink={ink}
      style={heroStyle}
      className="status-hero-banner relative overflow-hidden rounded-2xl border border-gray-200 bg-white shadow-sm"
    >
      <div
        aria-hidden="true"
        className="absolute inset-y-0 left-0 w-1.5"
        style={{ backgroundColor: accentColor }}
      />
      <div className="flex flex-col gap-3 py-4 pl-6 pr-5 sm:flex-row sm:items-center sm:justify-between sm:gap-6 sm:py-5 sm:pl-7 sm:pr-6">
        <div className="flex min-w-0 items-center gap-3.5 sm:gap-4">
          <div
            aria-hidden="true"
            className={`flex h-10 w-10 flex-none items-center justify-center rounded-full shadow-sm sm:h-11 sm:w-11 ${inkClassName}`}
            style={{ backgroundColor: accentColor }}
          >
            <Icon
              icon={getIconForKind(props.kind)}
              className="h-5 w-5 sm:h-6 sm:w-6"
              thick={ThickProp.Thick}
            />
          </div>
          <h2 className="min-w-0 break-words text-base font-semibold tracking-tight text-gray-900 sm:text-xl">
            {props.title}
          </h2>
        </div>

        {props.uptimeLabel ? (
          <div className="flex flex-none items-center sm:justify-end">
            <span
              data-testid="status-hero-uptime"
              className="inline-flex items-center rounded-full border border-gray-200 bg-gray-50 px-3 py-1 text-xs font-semibold tabular-nums text-gray-700 sm:px-3.5 sm:py-1.5 sm:text-sm"
            >
              {props.uptimeLabel}
            </span>
          </div>
        ) : null}
      </div>
    </div>
  );
};

export default StatusHeroBanner;
